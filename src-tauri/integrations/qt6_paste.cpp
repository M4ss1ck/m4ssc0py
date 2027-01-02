// Sends Ctrl+V of copied or cut files in Dolphin and PCManFM-Qt to m4ssc0py.
//
// One plugin, loaded in two ways. Dolphin loads everything in kf6/overlayicon while it starts.
// PCManFM-Qt has no plugins of its own, so Qt loads this as a "generic" plugin. Either way the
// constructor is all that runs, and in any other program it does nothing.
//
// Only Qt itself is needed to build it. What the file managers keep to themselves is looked up
// while running, and if something is not as expected the paste is left alone.

#include <QAbstractItemView>
#include <QAction>
#include <QApplication>
#include <QClipboard>
#include <QFileInfo>
#include <QGenericPlugin>
#include <QKeyEvent>
#include <QLineEdit>
#include <QMimeData>
#include <QPlainTextEdit>
#include <QPointer>
#include <QProcess>
#include <QSet>
#include <QShortcut>
#include <QSortFilterProxyModel>
#include <QStandardPaths>
#include <QTextEdit>
#include <QUrl>

#include <dlfcn.h>
#include <sys/uio.h>
#include <unistd.h>

// The settings screen recognises its own files by this text.
__attribute__((used)) static const char mark[] = "Installed by m4ssc0py";

static const QString gnomeFiles = QStringLiteral("x-special/gnome-copied-files");
static const QString kdeCut = QStringLiteral("application/x-kde-cutselection");

template <typename T> static T find(const char *name)
{
    return reinterpret_cast<T>(dlsym(RTLD_DEFAULT, name));
}

// Reads a pointer without crashing if the address is not valid.
static void *readPointer(const void *address)
{
    void *value = nullptr;
    iovec to{&value, sizeof value};
    iovec from{const_cast<void *>(address), sizeof value};
    return process_vm_readv(getpid(), &to, 1, &from, 1, 0) == sizeof value ? value : nullptr;
}

static QWidget *parentOfClass(QWidget *widget, const char *name)
{
    while (widget && !widget->inherits(name))
        widget = widget->parentWidget();
    return widget;
}

// Dolphin: DolphinView::url() is exported by libdolphinprivate.
static QUrl dolphinFolder(QWidget *focus)
{
    QWidget *view = parentOfClass(focus, "DolphinView");
    static const auto url = find<QUrl (*)(const void *)>("_ZNK11DolphinView3urlEv");
    return view && url ? url(view) : QUrl();
}

// PCManFM-Qt: the folder is the first member of Fm::FolderModel, after what Qt puts there.
// The class of what is found is checked before it is used.
static QUrl pcmanfmFolder(QWidget *focus)
{
    auto *list = qobject_cast<QAbstractItemView *>(focus);
    if (!list || !parentOfClass(list, "Fm::FolderView"))
        return {};
    QAbstractItemModel *model = list->model();
    while (auto *proxy = qobject_cast<QAbstractProxyModel *>(model))
        model = proxy->sourceModel();
    if (!model || !model->inherits("Fm::FolderModel"))
        return {};
    static const auto folderClass = find<char *>("_ZTVN2Fm6FolderE");
    static const auto pathOf = find<void *const *(*)(const void *)>("_ZNK2Fm6Folder4pathEv");
    static const auto uriOf = find<char *(*)(void *)>("g_file_get_uri");
    static const auto release = find<void (*)(void *)>("g_free");
    if (!folderClass || !pathOf || !uriOf || !release)
        return {};
    void *folder = readPointer(reinterpret_cast<char *>(model) + sizeof(QAbstractListModel));
    // Objects point 2 pointers into the table of their class.
    if (!folder || readPointer(folder) != folderClass + 2 * sizeof(void *))
        return {};
    void *file = *pathOf(folder);
    if (!file)
        return {};
    char *uri = uriOf(file);
    const QUrl url = QUrl::fromEncoded(uri, QUrl::StrictMode);
    release(uri);
    return url;
}

// What is on the clipboard, in the form that m4ssc0py reads. Empty if it is not files.
static QByteArray copiedFiles()
{
    const QMimeData *data = QGuiApplication::clipboard()->mimeData();
    if (!data)
        return {};
    if (data->hasFormat(gnomeFiles))
        return data->data(gnomeFiles);
    if (!data->hasUrls())
        return {};
    QByteArray list = data->data(kdeCut).startsWith('1') ? "cut" : "copy";
    for (const QUrl &url : data->urls())
        list += '\n' + url.toEncoded();
    return list;
}

class PasteFilter : public QObject
{
public:
    PasteFilter(QObject *parent, bool dolphin) : QObject(parent), m_dolphin(dolphin) {}

    bool eventFilter(QObject *, QEvent *event) override
    {
        // Qt first asks if the focused widget wants the key for itself. Saying yes keeps the
        // paste shortcut from running, and then the key itself arrives.
        const bool asks = event->type() == QEvent::ShortcutOverride;
        if (!asks && event->type() != QEvent::KeyPress)
            return false;
        auto *key = static_cast<QKeyEvent *>(event);
        if (key->key() != Qt::Key_V || key->modifiers() != Qt::ControlModifier)
            return false;
        const QUrl folder = focusedFolder();
        if (folder.isEmpty())
            return false;
        const QString launcher = QStandardPaths::writableLocation(QStandardPaths::GenericDataLocation)
            + QStringLiteral("/m4ssc0py/paste");
        const QByteArray files = copiedFiles();
        if (files.isEmpty() || !QFileInfo(launcher).isExecutable())
            return false;
        // One press is one paste, even if the key is held down. A second press of the same files
        // waits for the answer to the first.
        if (!asks && !key->isAutoRepeat() && !m_pending.contains({folder, files}))
            handOver(launcher, folder, files);
        event->accept();
        return true;
    }

private:
    // Empty for text fields, side panels, the terminal and folders that are not on this computer.
    QUrl focusedFolder() const
    {
        QWidget *focus = QApplication::focusWidget();
        if (!focus || QApplication::activePopupWidget() || qobject_cast<QLineEdit *>(focus)
            || qobject_cast<QTextEdit *>(focus) || qobject_cast<QPlainTextEdit *>(focus))
            return {};
        const QUrl folder = m_dolphin ? dolphinFolder(focus) : pcmanfmFolder(focus);
        return folder.isLocalFile() ? folder : QUrl();
    }

    void handOver(const QString &launcher, const QUrl &folder, const QByteArray &files)
    {
        m_pending.insert({folder, files});
        QPointer<QWidget> window = QApplication::activeWindow();
        auto *process = new QProcess(this);
        auto *changed = new QObject(process);
        connect(QGuiApplication::clipboard(), &QClipboard::dataChanged, changed,
                [changed] { changed->setObjectName(QStringLiteral("yes")); });
        const auto done = [this, process, changed, window, folder, files](bool accepted) {
            if (!m_pending.remove({folder, files}))
                return; // A process that fails can say so twice.
            process->deleteLater();
            if (!accepted)
                pasteNormally(window, folder);
            else if (files.startsWith("cut") && changed->objectName().isEmpty())
                QGuiApplication::clipboard()->clear(); // A cut can be pasted once.
        };
        connect(process, &QProcess::finished, this, [done](int code, QProcess::ExitStatus status) {
            done(status == QProcess::NormalExit && code == 0);
        });
        connect(process, &QProcess::errorOccurred, this, [done](QProcess::ProcessError error) {
            if (error == QProcess::FailedToStart)
                done(false);
        });
        process->setStandardOutputFile(QProcess::nullDevice());
        process->setStandardErrorFile(QProcess::nullDevice());
        process->start(launcher, {QStringLiteral("--paste-into"),
                                  QString::fromLatin1(folder.toEncoded()), QStringLiteral("--stdin")});
        process->write(files);
        process->closeWriteChannel();
    }

    // Runs the file manager's own paste, unless the user has gone somewhere else meanwhile.
    void pasteNormally(QWidget *window, const QUrl &folder)
    {
        if (window && window == QApplication::activeWindow() && focusedFolder() == folder) {
            // A public slot of Dolphin's file view, which pastes into the folder it shows.
            QWidget *view = parentOfClass(QApplication::focusWidget(), "DolphinView");
            if (view && QMetaObject::invokeMethod(view, "paste"))
                return;
            if (auto *action = window->findChild<QAction *>(QStringLiteral("actionPaste"))) {
                action->trigger();
                return;
            }
            // The desktop of PCManFM-Qt has a shortcut and no action.
            for (QShortcut *shortcut : window->findChildren<QShortcut *>()) {
                if (shortcut->key() == QKeySequence(Qt::CTRL | Qt::Key_V)) {
                    Q_EMIT shortcut->activated();
                    return;
                }
            }
        }
        QProcess::startDetached(QStringLiteral("notify-send"),
                                {QStringLiteral("-a"), QStringLiteral("m4ssc0py"),
                                 QStringLiteral("Nothing was pasted"),
                                 QStringLiteral("m4ssc0py did not take the files. Press Ctrl+V again.")});
    }

    const bool m_dolphin;
    QSet<QPair<QUrl, QByteArray>> m_pending;
};

class M4ssc0pyPastePlugin : public QGenericPlugin
{
    Q_OBJECT
    Q_PLUGIN_METADATA(IID "org.qt-project.Qt.QGenericPluginFactoryInterface" FILE "qt6_paste.json")
public:
    M4ssc0pyPastePlugin()
    {
        const QString program = QFileInfo(QFileInfo(QStringLiteral("/proc/self/exe")).symLinkTarget()).fileName();
        const bool dolphin = program == QLatin1String("dolphin");
        static bool installed = false;
        if (installed || !qApp || !(dolphin || program == QLatin1String("pcmanfm-qt")))
            return;
        installed = true;
        qApp->installEventFilter(new PasteFilter(qApp, dolphin));
    }

    QObject *create(const QString &, const QString &) override { return new QObject; }
};

#include "qt6_paste.moc"
