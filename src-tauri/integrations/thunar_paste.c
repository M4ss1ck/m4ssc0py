/* Sends Ctrl+V of copied or cut files in Thunar to m4ssc0py.
 *
 * Thunar looks for its own extensions only in a system folder, so this is a GTK 3 module, which
 * a user can turn on alone. GTK loads it into every GTK 3 program; anywhere but in Thunar it
 * does nothing. Names that belong to Thunar are looked up while running, and if one is missing
 * the paste is left alone. If m4ssc0py is missing or refuses, the same key press is handed back.
 */

#define _GNU_SOURCE /* RTLD_DEFAULT, in older C libraries */
#define GDK_DISABLE_DEPRECATION_WARNINGS
#include <dlfcn.h>
#include <gtk/gtk.h>
#include <string.h>
#include <unistd.h>

/* The settings screen recognises its own files by this text. */
__attribute__((used)) static const char mark[] = "Installed by m4ssc0py";

static GHashTable *reading; /* folders whose paste is waiting for the clipboard */
static GList *pending;      /* every Paste that m4ssc0py is answering for */
static gboolean replaying = FALSE;

typedef struct {
    GtkWidget *window; /* set to NULL if it closes */
    GdkEvent *event;
    GBytes *files;
    char *uri;
} Paste;

static gboolean is_paste(GdkEventKey *event)
{
    if ((event->state & gtk_accelerator_get_default_mod_mask()) != GDK_CONTROL_MASK)
        return FALSE;
    if (event->keyval == GDK_KEY_v || event->keyval == GDK_KEY_V)
        return TRUE;
    /* Keyboards with another alphabet: what the same key gives in the first layout. Layouts
     * with Latin letters in other places, such as Dvorak, must not match by position. */
    if (gdk_keyval_to_unicode(event->keyval) < 0x250)
        return FALSE;
    guint keyval = 0;
    GdkKeymap *keymap = gdk_keymap_get_for_display(gdk_window_get_display(event->window));
    return gdk_keymap_translate_keyboard_state(keymap, event->hardware_keycode, 0, 0, &keyval,
                                               NULL, NULL, NULL)
        && keyval == GDK_KEY_v;
}

/* The link of the folder that has the keyboard. NULL for text fields, side panes and folders
 * that are not on this computer. */
static char *focused_folder(GtkWidget *window)
{
    if (!GTK_IS_WINDOW(window) || strcmp(G_OBJECT_TYPE_NAME(window), "ThunarWindow") != 0)
        return NULL;
    GtkWidget *focus = gtk_window_get_focus(GTK_WINDOW(window));
    GType view = g_type_from_name("ThunarStandardView");
    if (!focus || !view || GTK_IS_EDITABLE(focus) || GTK_IS_TEXT_VIEW(focus)
        || !gtk_widget_get_ancestor(focus, view)
        || !g_object_class_find_property(G_OBJECT_GET_CLASS(window), "current-directory"))
        return NULL;
    char *(*get_uri)(gpointer) = NULL;
    *(void **)&get_uri = dlsym(RTLD_DEFAULT, "thunarx_file_info_get_uri");
    GObject *folder = NULL;
    g_object_get(window, "current-directory", &folder, NULL);
    char *uri = folder && get_uri ? get_uri(folder) : NULL;
    g_clear_object(&folder);
    if (uri && !g_str_has_prefix(uri, "file://"))
        g_clear_pointer(&uri, g_free);
    return uri;
}

static GBytes *copied_files(void)
{
    GtkSelectionData *data =
        gtk_clipboard_wait_for_contents(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD),
                                        gdk_atom_intern_static_string("x-special/gnome-copied-files"));
    int size = data ? gtk_selection_data_get_length(data) : 0;
    GBytes *files = size > 0 ? g_bytes_new(gtk_selection_data_get_data(data), size) : NULL;
    if (data)
        gtk_selection_data_free(data);
    return files;
}

/* A cut can be pasted once. Leaves the clipboard alone if it has changed since. */
static void forget_cut(GBytes *files)
{
    gsize size;
    const char *text = g_bytes_get_data(files, &size);
    if (size < 3 || memcmp(text, "cut", 3) != 0)
        return;
    GBytes *now = copied_files();
    if (now && g_bytes_equal(now, files)) {
        /* Only the owner can empty it, so take it first. */
        GtkClipboard *clipboard = gtk_clipboard_get(GDK_SELECTION_CLIPBOARD);
        gtk_clipboard_set_text(clipboard, "", 0);
        gtk_clipboard_clear(clipboard);
    }
    if (now)
        g_bytes_unref(now);
}

static void paste_normally(Paste *paste)
{
    char *uri = focused_folder(paste->window);
    if (g_strcmp0(uri, paste->uri) == 0) {
        replaying = TRUE;
        gtk_main_do_event(paste->event);
        replaying = FALSE;
    } else {
        /* Another folder is open now, and a normal paste would land there. */
        char *note[] = {"notify-send", "-a", "m4ssc0py", "Nothing was pasted",
                        "m4ssc0py did not take the files. Press Ctrl+V again.", NULL};
        g_spawn_async(NULL, note, NULL, G_SPAWN_SEARCH_PATH, NULL, NULL, NULL, NULL);
    }
    g_free(uri);
}

static void exited(GObject *source, GAsyncResult *result, gpointer data)
{
    GSubprocess *process = G_SUBPROCESS(source);
    Paste *paste = data;
    g_subprocess_wait_finish(process, result, NULL);
    pending = g_list_remove(pending, paste);
    if (g_subprocess_get_if_exited(process) && g_subprocess_get_exit_status(process) == 0)
        forget_cut(paste->files);
    else
        paste_normally(paste);
    if (paste->window)
        g_object_remove_weak_pointer(G_OBJECT(paste->window), (gpointer *)&paste->window);
    gdk_event_free(paste->event);
    g_bytes_unref(paste->files);
    g_free(paste->uri);
    g_free(paste);
}

static void sent(GObject *source, GAsyncResult *result, gpointer data)
{
    g_subprocess_communicate_finish(G_SUBPROCESS(source), result, NULL, NULL, NULL);
    /* The pipes can close before the process ends. */
    g_subprocess_wait_async(G_SUBPROCESS(source), NULL, exited, data);
}

/* Whether m4ssc0py is now looking at the paste. Takes both values if so. */
static gboolean hand_over(GtkWidget *window, GdkEventKey *event, char *uri, GBytes *files)
{
    char *launcher = g_build_filename(g_get_user_data_dir(), "m4ssc0py", "paste", NULL);
    GSubprocess *process = NULL;
    if (access(launcher, X_OK) == 0)
        process = g_subprocess_new(G_SUBPROCESS_FLAGS_STDIN_PIPE | G_SUBPROCESS_FLAGS_STDERR_SILENCE,
                                   NULL, launcher, "--paste-into", uri, "--stdin", NULL);
    g_free(launcher);
    if (!process)
        return FALSE;
    Paste *paste = g_new0(Paste, 1);
    paste->window = window;
    g_object_add_weak_pointer(G_OBJECT(window), (gpointer *)&paste->window);
    paste->event = gdk_event_copy((GdkEvent *)event);
    paste->files = files;
    paste->uri = uri;
    pending = g_list_prepend(pending, paste);
    g_subprocess_communicate_async(process, files, NULL, sent, paste);
    g_object_unref(process);
    return TRUE;
}

static gboolean is_pending(const char *uri, GBytes *files)
{
    for (GList *item = pending; item; item = item->next) {
        Paste *paste = item->data;
        if (strcmp(paste->uri, uri) == 0 && g_bytes_equal(paste->files, files))
            return TRUE;
    }
    return FALSE;
}

/* Sees every key before its window does. Returning TRUE keeps the key. */
static gint on_key(GtkWidget *widget, GdkEventKey *event, gpointer data)
{
    (void)data;
    if (replaying || event->type != GDK_KEY_PRESS || !is_paste(event))
        return FALSE;
    GtkWidget *window = gtk_widget_get_toplevel(widget);
    GtkWidget *grab = gtk_grab_get_current();
    if (grab && gtk_widget_get_toplevel(grab) != window)
        return FALSE; /* A dialog is open on top. */
    char *uri = focused_folder(window);
    if (!uri)
        return FALSE;
    if (g_hash_table_contains(reading, uri)) {
        g_free(uri);
        return TRUE;
    }
    /* GTK handles other events while it waits for the clipboard: this key again, or the window
     * being closed. */
    g_hash_table_add(reading, g_strdup(uri));
    g_object_ref(window);
    GBytes *files = copied_files();
    g_hash_table_remove(reading, uri);
    /* Swallows the key while it is held down, or while m4ssc0py is still answering. */
    gboolean repeated = files && is_pending(uri, files);
    gboolean taken = files && !repeated && hand_over(window, event, uri, files);
    g_object_unref(window);
    if (!taken) {
        if (files)
            g_bytes_unref(files);
        g_free(uri);
    }
    return taken || repeated;
}

G_MODULE_EXPORT void gtk_module_init(gint *argc, gchar ***argv)
{
    (void)argc;
    (void)argv;
    char *program = g_file_read_link("/proc/self/exe", NULL);
    const char *name = program ? strrchr(program, '/') : NULL;
    if (name && g_ascii_strcasecmp(name, "/thunar") == 0 && !reading) {
        reading = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, NULL);
        G_GNUC_BEGIN_IGNORE_DEPRECATIONS
        gtk_key_snooper_install(on_key, NULL);
        G_GNUC_END_IGNORE_DEPRECATIONS
    }
    g_free(program);
}

/* GTK unloads modules when the setting changes, which would leave the key handler dangling. */
G_MODULE_EXPORT const gchar *g_module_check_init(GModule *module)
{
    g_module_make_resident(module);
    return NULL;
}
