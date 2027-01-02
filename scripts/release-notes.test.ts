import { execFileSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";

const script = join(__dirname, "release-notes.sh");
let dir: string;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "release-notes-"));
});
afterEach(() => rmSync(dir, { recursive: true }));

/** Runs the script with a fake gh. Returns the notes and what it asked GitHub to generate. */
function notes(tag: string, published: string[], body = "") {
  writeFileSync(join(dir, "published"), published.map((t) => `${t}\n`).join(""));
  writeFileSync(join(dir, "body"), body);
  writeFileSync(
    join(dir, "gh"),
    `#!/bin/bash
case "$*" in
  *generate-notes*) echo "$*" > "${dir}/asked"; cat "${dir}/body" ;;
  *) cat "${dir}/published" ;;
esac
`,
  );
  chmodSync(join(dir, "gh"), 0o755);
  const output = execFileSync(script, [tag], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
    env: { ...process.env, PATH: `${dir}:${process.env.PATH}`, GITHUB_REPOSITORY: "me/app" },
  });
  const asked = readFileSync(join(dir, "asked"), "utf8");
  return { output, asked, since: /previous_tag_name=(\S+)/.exec(asked)?.[1] };
}

test("starts at the last published release", () => {
  const { asked, since } = notes("v0.2.1", ["v0.2.0", "v0.1.4", "v0.1.3"]);
  expect(asked).toContain("tag_name=v0.2.1");
  expect(since).toBe("v0.2.0");
});

test("compares versions as numbers", () => {
  expect(notes("v0.11.0", ["v0.9.0", "v0.10.0", "v0.2.0"]).since).toBe("v0.10.0");
});

test("skips newer releases, the release itself and other tags", () => {
  expect(notes("v0.2.0", ["v0.2.1", "v0.2.0", "v0.1.4", "nightly"]).since).toBe("v0.1.4");
});

test("lets GitHub choose for the first release", () => {
  expect(notes("v0.1.0", []).since).toBeUndefined();
});

test("leaves out the pull requests that only set the version", () => {
  const { output } = notes(
    "v0.2.1",
    ["v0.2.0"],
    `## What's Changed
* chore: release 0.2.0 by @me in https://github.com/me/app/pull/9
* chore: release notes in the app by @me in https://github.com/me/app/pull/10
* fix: paste by @me in https://github.com/me/app/pull/11
`,
  );
  expect(output).toBe(`## What's Changed
* chore: release notes in the app by @me in https://github.com/me/app/pull/10
* fix: paste by @me in https://github.com/me/app/pull/11
`);
});
