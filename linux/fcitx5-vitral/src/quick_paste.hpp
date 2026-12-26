#pragma once

#include "vitral_tokens.hpp"
#include <KWindowEffects>
#include <LayerShellQt/Window>
#include <QApplication>
#include <QCache>
#include <QComboBox>
#include <QCursor>
#include <QDateTime>
#include <QDialogButtonBox>
#include <QDir>
#include <QDrag>
#include <QDragEnterEvent>
#include <QDesktopServices>
#include <QSet>
#include <QFileDialog>
#include <QFile>
#include <QFileInfo>
#include <QHideEvent>
#include <QHBoxLayout>
#include <QHash>
#include <QImageReader>
#include <QInputDialog>
#include <QInputMethodEvent>
#include <QJsonArray>
#include <QJsonObject>
#include <QKeyEvent>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QMenu>
#include <QMessageBox>
#include <QMimeData>
#include <QPainter>
#include <QPainterPath>
#include <QPlainTextEdit>
#include <QPointer>
#include <QProcess>
#include <QPushButton>
#include <QRegularExpression>
#include <QSaveFile>
#include <QScreen>
#include <QScrollArea>
#include <QScrollBar>
#include <QSignalBlocker>
#include <QStackedWidget>
#include <QStandardPaths>
#include <QStyledItemDelegate>
#include <QStyle>
#include <QTemporaryDir>
#include <QTextLayout>
#include <QTimer>
#include <QToolButton>
#include <QUrl>
#include <QUuid>
#include <QVBoxLayout>
#include <QWindow>
#include <algorithm>
#include <functional>
#include <memory>
#include <unistd.h>

namespace vitral::quickpaste {
inline bool isImage(const QJsonObject &entry) {
  return entry["kind"].toString() == "image";
}
inline QString imagePath(const QJsonObject &entry) {
  return entry["media"].toObject()["blob_path"].toString();
}
inline QString byteSize(qint64 bytes) {
  if (bytes >= 1024 * 1024)
    return QString::number(bytes / (1024.0 * 1024), 'f', 1) + " MB";
  if (bytes >= 1024)
    return QString::number(bytes / 1024.0, 'f', 1) + " KB";
  return QString::number(bytes) + " B";
}
inline QString title(const QJsonObject &entry) {
  if (entry.contains("file_name")) return entry["file_name"].toString();
  if (!isImage(entry))
    return entry["content"].toString();
  const auto media = entry["media"].toObject();
  return media["source_name"].toString().isEmpty()
             ? QString("图片 %1×%2").arg(media["width"].toInt()).arg(media["height"].toInt())
             : media["source_name"].toString();
}
inline QString metadata(const QJsonObject &entry) {
  if (entry.contains("file_name")) {
    return QString("%1  ·  %2  ·  %3").arg(
        entry["local_path"].toString().isEmpty() ? "点击下载" : "打开或拖出",
        byteSize(entry["size_bytes"].toInteger()), entry["sender_device_name"].toString());
  }
  QStringList parts;
  if (isImage(entry)) {
    const auto media = entry["media"].toObject();
    parts << QString("%1×%2").arg(media["width"].toInt()).arg(media["height"].toInt())
          << byteSize(media["byte_len"].toInteger());
    if (!QFileInfo::exists(imagePath(entry)))
      parts << "点击拉取原图";
  } else {
    if (entry["kind"].toString() == "html") parts << "HTML";
    const auto content = entry["content"].toString();
    const auto characters = std::count_if(content.cbegin(), content.cend(), [](QChar c) { return !c.isLowSurrogate(); });
    parts << QString("%1 字符").arg(characters);
  }
  if (!entry["source_device"].toString().isEmpty())
    parts << entry["source_device"].toString();
  if (entry["pinned"].toBool())
    parts << (entry["shortcut_code"].toString().isEmpty()
                  ? QString("置顶") : "置顶 · " + entry["shortcut_code"].toString());
  if (!entry["group"].toString().isEmpty())
    parts << entry["group"].toString();
  return parts.join("  ·  ");
}

class HistoryList final : public QListWidget {
public:
  using QListWidget::QListWidget;
  std::function<void()> dragCurrent;
protected:
  QItemSelectionModel::SelectionFlags selectionCommand(const QModelIndex &, const QEvent *) const override {
    return QItemSelectionModel::NoUpdate; // Selection order is maintained by the popup.
  }
  void startDrag(Qt::DropActions) override {
    if (dragCurrent)
      dragCurrent();
  }
};

class EntryDelegate final : public QStyledItemDelegate {
public:
  explicit EntryDelegate(QObject *parent) : QStyledItemDelegate(parent) {}
  const tokens::ThemePalette *colors = &tokens::kDarkTheme;
  QSize sizeHint(const QStyleOptionViewItem &, const QModelIndex &) const override {
    return {420, 86};
  }
  void paint(QPainter *p, const QStyleOptionViewItem &option,
             const QModelIndex &index) const override {
    const auto entry = index.data(Qt::UserRole).toJsonObject();
    p->save();
    p->setRenderHint(QPainter::Antialiasing);
    const auto box = option.rect.adjusted(1, 2, -1, -2);
    const bool selected = option.state & QStyle::State_Selected;
    p->setBrush(QColor::fromRgba((selected ? colors->accent_soft : colors->surface_key_function).argb));
    p->setPen(selected ? QPen(QColor::fromRgba(colors->accent_primary.argb), 1) : QPen(Qt::NoPen));
    p->drawRoundedRect(box, 10, 10);
    int left = box.left() + 12;
    const int badge = index.data(Qt::UserRole + 1).toInt();
    if (badge > 0 && badge <= 9) {
      p->setPen(QColor::fromRgba(colors->text_secondary.argb));
      p->drawText(QRect(left, box.top(), 18, box.height()), Qt::AlignCenter, QString::number(badge));
    }
    left += 26;
    if (isImage(entry)) {
      const auto media = entry["media"].toObject();
      auto path = media["thumb_path"].toString();
      if (!QFileInfo::exists(path))
        path = imagePath(entry);
      const auto key = media["sha256"].toString();
      const QPixmap *thumb = thumbnails_.object(key);
      if (!thumb && !key.isEmpty() && QFileInfo::exists(path)) {
        QImageReader reader(path);
        reader.setScaledSize(reader.size().scaled(128, 96, Qt::KeepAspectRatio));
        auto pixmap = QPixmap::fromImage(reader.read());
        if (!pixmap.isNull()) {
          thumbnails_.insert(key, new QPixmap(pixmap));
          thumb = thumbnails_.object(key);
        }
      }
      const QRect imageBox(left, box.center().y() - 24, 64, 48);
      p->save();
      QPainterPath clip;
      clip.addRoundedRect(imageBox, 6, 6);
      p->setClipPath(clip);
      if (thumb) {
        const auto fit = thumb->size().scaled(imageBox.size(), Qt::KeepAspectRatio);
        p->drawPixmap(QRect(imageBox.center() - QPoint(fit.width() / 2, fit.height() / 2), fit), *thumb);
      } else {
        p->setPen(QColor::fromRgba(colors->text_secondary.argb));
        p->drawText(imageBox, Qt::AlignCenter, "图片");
      }
      p->restore();
      left += 76;
    }
    p->setPen(QColor::fromRgba(colors->text_primary.argb));
    auto font = option.font;
    font.setPointSize(11);
    p->setFont(font);
    const QFontMetrics fm(font);
    const int width = std::max(1, box.right() - left - 12);
    // Bound the layout to two lines even for megabyte-sized text entries.
    auto text = title(entry).left(1200);
    text.replace('\r', ' ');
    text.replace('\n', QChar::LineSeparator);
    QTextLayout textLayout(text, font);
    QTextOption textOption;
    textOption.setWrapMode(QTextOption::WrapAtWordBoundaryOrAnywhere);
    textLayout.setTextOption(textOption);
    textLayout.beginLayout();
    auto firstLine = textLayout.createLine();
    if (firstLine.isValid()) {
      firstLine.setLineWidth(width);
      firstLine.draw(p, QPointF(left, box.top() + 10));
      const auto second = text.mid(firstLine.textLength()).simplified();
      p->drawText(QRect(left, box.top() + 30, width, 20), Qt::AlignVCenter,
                  fm.elidedText(second, Qt::ElideRight, width));
    }
    textLayout.endLayout();
    font.setPointSize(9);
    p->setFont(font);
    p->setPen(QColor::fromRgba(colors->text_secondary.argb));
    p->drawText(QRect(left, box.bottom() - 24, width, 20), Qt::AlignVCenter,
                QFontMetrics(font).elidedText(index.data(Qt::UserRole + 2).toString(), Qt::ElideRight, width));
    p->restore();
  }
private:
  mutable QCache<QString, QPixmap> thumbnails_{128};
};
} // namespace vitral::quickpaste

class QuickPastePopup final : public QWidget {
public:
  using Reply = std::function<void(QJsonObject)>;
  using Request = std::function<void(QString, QJsonObject, Reply)>;
  struct Callbacks {
    Request request;
    std::function<bool(const QString &, const QString &)> writeTextToSystem;
    std::function<bool(const QJsonObject &)> writeImageToSystem;
    std::function<bool(const QJsonObject &)> writeEntryToSystem;
    std::function<bool(const QJsonObject &, const QString &)> writeImageFileUriToSystem;
    std::function<bool(const QString &)> systemClipboardMatches;
    std::function<void(const QString &)> notice;
    std::function<void()> visibilityChanged;
  };

  explicit QuickPastePopup(QWidget *owner, Callbacks callbacks)
      : QWidget(owner, Qt::Window | Qt::FramelessWindowHint | Qt::WindowStaysOnTopHint),
        callbacks_(std::move(callbacks)) {
    setAttribute(Qt::WA_TranslucentBackground);
    setAcceptDrops(true);
    setWindowTitle("Vitral Quick Paste");
    setAccessibleName("剪贴板快速粘贴");
    auto *layout = new QVBoxLayout(this);
    layout->setContentsMargins(14, 14, 14, 12);
    layout->setSpacing(10);
    auto *top = new QHBoxLayout;
    search_ = new QLineEdit(this);
    search_->setPlaceholderText("搜索历史 / 简码 / 文件名 / 识别文字 / 设备…");
    search_->setAccessibleName("搜索剪贴板历史");
    search_->setClearButtonEnabled(true);
    search_->setAcceptDrops(false);
    top->addWidget(search_, 1);
    pause_ = button(top, "暂停", "暂停或恢复剪贴板监听", [this] { togglePaused(); });
    clear_ = button(top, "清空", "清空未置顶记录", [this] { clearUnpinned(); });
    button(top, "管理", "打开管理中心", [this] {
      hide();
      if (!QProcess::startDetached("vitral-desktop", {filesTab() ? "--filebox" : "--clipboard"}))
        callbacks_.notice("无法打开管理中心");
    });
    closeFiles_ = button(top, "关闭", "关闭文件浮窗", [this] { hide(); });
    closeFiles_->hide();
    layout->addLayout(top);
    auto *filters = new QHBoxLayout;
    for (const auto &name : {"全部", "置顶", "图片", "链接", "文本", "文件"}) {
      auto *chip = button(filters, name, name, [this, i = chips_.size()] { setCategory(i); });
      chip->setCheckable(true);
      chips_.append(chip);
    }
    filters->addStretch();
    groups_ = new QComboBox(this);
    groups_->setAccessibleName("按分组筛选");
    filters->addWidget(groups_);
    layout->addLayout(filters);
    stack_ = new QStackedWidget(this);
    list_ = new vitral::quickpaste::HistoryList(this);
    list_->setAccessibleName("剪贴板历史");
    list_->setSelectionMode(QAbstractItemView::MultiSelection);
    list_->setVerticalScrollMode(QAbstractItemView::ScrollPerPixel);
    list_->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    list_->setDragEnabled(true);
    list_->setContextMenuPolicy(Qt::CustomContextMenu);
    delegate_ = new vitral::quickpaste::EntryDelegate(list_);
    list_->setItemDelegate(delegate_);
    list_->dragCurrent = [this] { dragCurrent(); };
    stack_->addWidget(list_);
    preview_ = new QScrollArea(this);
    preview_->setWidgetResizable(true);
    previewBody_ = new QWidget(preview_);
    auto *previewLayout = new QVBoxLayout(previewBody_);
    previewMeta_ = new QLabel(previewBody_);
    previewMeta_->setWordWrap(true);
    previewMeta_->setTextFormat(Qt::PlainText);
    previewLayout->addWidget(previewMeta_);
    previewText_ = new QPlainTextEdit(previewBody_);
    previewText_->setReadOnly(true);
    previewLayout->addWidget(previewText_, 1);
    previewImage_ = new QLabel(previewBody_);
    previewImage_->setAlignment(Qt::AlignCenter);
    previewLayout->addWidget(previewImage_, 1);
    auto *ocrActions = new QHBoxLayout;
    ocrButton_ = button(ocrActions, "OCR 识字", "离线识别图片文字（Ctrl+O）", [this] { recognizeImage(); });
    copyOcrButton_ = button(ocrActions, "复制识别文字", "复制当前图片的识别文字", [this] { copyOcrText(); });
    ocrActions->addStretch();
    previewLayout->addLayout(ocrActions);
    preview_->setWidget(previewBody_);
    stack_->addWidget(preview_);
    layout->addWidget(stack_, 1);
    entityBar_ = new QScrollArea(this);
    entityBar_->setAccessibleName("单独粘贴识别出的内容");
    entityBar_->setVerticalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    entityBar_->setFixedHeight(52);
    entityBar_->setWidgetResizable(true);
    entityBar_->hide();
    layout->addWidget(entityBar_);
    selectionBar_ = new QWidget(this);
    auto *selectionLayout = new QHBoxLayout(selectionBar_);
    selectionLayout->setContentsMargins(0, 0, 0, 0);
    selectionCount_ = new QLabel(selectionBar_);
    selectionLayout->addWidget(selectionCount_);
    selectionLayout->addStretch();
    mergeButton_ = button(selectionLayout, "合并粘贴", "按选择顺序合并粘贴", [this] { mergePaste(); });
    button(selectionLayout, "清除", "清除多选", [this] { clearSelection(); });
    selectionBar_->hide();
    layout->addWidget(selectionBar_);
    hint_ = new QLabel("↑↓ 选择 · Enter 粘贴 · Ctrl+1…9 快贴 · Tab 分类 · F3 预览", this);
    hint_->setWordWrap(true);
    hint_->setTextFormat(Qt::PlainText);
    layout->addWidget(hint_);
    for (auto *widget : {static_cast<QWidget *>(search_), static_cast<QWidget *>(list_),
                         list_->viewport(), static_cast<QWidget *>(previewText_),
                         static_cast<QWidget *>(ocrButton_), static_cast<QWidget *>(copyOcrButton_),
                         static_cast<QWidget *>(mergeButton_)})
      widget->installEventFilter(this);
    connect(search_, &QLineEdit::textChanged, this, [this] { rebuild(); });
    connect(groups_, &QComboBox::currentIndexChanged, this, [this] { rebuild(); });
    connect(list_, &QListWidget::itemDoubleClicked, this, [this] {
      if (!filesTab() && QApplication::keyboardModifiers() == Qt::NoModifier) paste();
    });
    connect(list_, &QListWidget::itemClicked, this, [this](QListWidgetItem *item) {
      if (filesTab()) { activateFile(item->data(Qt::UserRole).toJsonObject()); return; }
      const auto mods = QApplication::keyboardModifiers();
      const auto id = item->data(Qt::UserRole).toJsonObject()["id"].toString();
      if (mods == Qt::ControlModifier) {
        cancelMerge();
        const bool removed = selectedIds_.removeOne(id);
        if (!removed) selectedIds_.append(id);
        if (removed && selectedIds_.size() == 1) {
          bool found = false;
          for (int row = 0; row < list_->count(); ++row)
            if (list_->item(row)->data(Qt::UserRole).toJsonObject()["id"].toString() == selectedIds_.front()) {
              list_->setCurrentRow(row);
              found = true;
              break;
            }
          if (!found) selectedIds_.clear();
        }
        selectionAnchorId_ = id;
        updateSelection();
        return;
      }
      if (mods == Qt::ShiftModifier) {
        cancelMerge();
        int anchor = list_->row(item);
        for (int i = 0; i < list_->count(); ++i)
          if (list_->item(i)->data(Qt::UserRole).toJsonObject()["id"].toString() == selectionAnchorId_) anchor = i;
        const int end = list_->row(item);
        const int step = anchor <= end ? 1 : -1;
        for (int row = anchor;; row += step) {
          const auto rangeId = list_->item(row)->data(Qt::UserRole).toJsonObject()["id"].toString();
          if (!selectedIds_.contains(rangeId)) selectedIds_.append(rangeId);
          if (row == end) break;
        }
        updateSelection();
        return;
      }
      clearSelection();
      selectionAnchorId_ = id;
      const auto entry = current();
      if (entry["kind"].toString() == "html") { paste(); return; }
      if (vitral::quickpaste::isImage(entry) && !QFileInfo::exists(vitral::quickpaste::imagePath(entry)))
        ensureImage(entry, [this](auto) { hint_->setText("原图已就绪 · Enter 粘贴 · F3 预览"); });
    });
    connect(list_, &QListWidget::currentRowChanged, this, [this] {
      invalidateOcr();
      updateSelection();
      if (stack_->currentWidget() == preview_)
        renderPreview();
    });
    connect(list_, &QListWidget::customContextMenuRequested, this, [this](QPoint point) { contextMenu(point); });
    connect(list_->verticalScrollBar(), &QScrollBar::valueChanged, this, [this] { updateBadges(); });
    setCategory(0);
    setPaletteColors(&vitral::tokens::kDarkTheme);
  }

  ~QuickPastePopup() override {
    // LayerShellQt::Window belongs to QWindow; never delete it separately.
    callbacks_.visibilityChanged = {};
    hide();
  }

  void setPaletteColors(const vitral::tokens::ThemePalette *colors) {
    colors_ = colors;
    delegate_->colors = colors;
    const auto css = [](const vitral::tokens::RgbaColor &color) { return QString::fromUtf8(color.css.data()); };
    setStyleSheet(QString(
        "QWidget{color:%1;font-size:12px;}"
        "QLineEdit,QComboBox,QPlainTextEdit{background:%2;border:1px solid %3;border-radius:8px;padding:7px;}"
        "QLineEdit:focus{border-color:%4;}"
        "QToolButton{background:%2;border:1px solid transparent;border-radius:7px;padding:6px;}"
        "QToolButton:hover,QToolButton:checked{background:%5;border-color:%4;}"
        "QToolButton[paused=\"true\"]{color:%6;background:%5;border-color:%4;font-weight:bold;}"
        "QListWidget,QScrollArea,QScrollArea>QWidget>QWidget{background:transparent;border:0;}"
        "QLabel{background:transparent;}"
        "QLabel#quickHint{color:%7;font-size:11px;}"
        "QMenu,QDialog{background:%8;color:%1;}"
        "QMenu::item:selected{background:%5;}"
        "QScrollBar:vertical{width:6px;background:transparent;}"
        "QScrollBar::handle:vertical{background:%3;border-radius:3px;min-height:20px;}"
        "QScrollBar::add-line:vertical,QScrollBar::sub-line:vertical{height:0;}")
        .arg(css(colors->text_primary), css(colors->surface_key_function), css(colors->border_specular),
             css(colors->accent_primary), css(colors->accent_soft), css(colors->accent_text),
             css(colors->text_secondary), css(colors->surface_popover)));
    hint_->setObjectName("quickHint");
    list_->viewport()->update();
    update();
  }

  void toggle(int editor, bool active, const QString &icId, const QString &fieldKind) {
    fieldKind_ = fieldKind;
    if (isVisible()) { hide(); return; }
    editor_ = editor;
    openedIcId_ = active ? icId : QString();
    ++session_;
    busy_ = false;
    clearSelection();
    stack_->setCurrentWidget(list_);
    search_->clear();
    composing_ = false;
    if (auto *screen = QGuiApplication::screenAt(QCursor::pos())) {
      const auto area = screen->availableGeometry();
      resize(std::min(660, area.width()), std::min(590, area.height()));
      if (!isWayland())
        move(std::clamp(QCursor::pos().x() - width() / 2, area.left(), area.right() - width() + 1),
             std::clamp(QCursor::pos().y() + 16, area.top(), area.bottom() - height() + 1));
    }
    winId();
    layer_ = configureLayer(this, "vitral-quick-paste");
    if (layer_)
      layer_->setDesiredSize(size());
    KWindowEffects::enableBlurBehind(windowHandle(), true);
    show();
    raise();
    activateWindow();
    search_->setFocus(Qt::ShortcutFocusReason);
    refreshEntities();
    refreshFiles();
    refresh();
    send("clipboard-media-stats", {}, [this](auto stats) { setPaused(stats["paused"].toBool()); });
    if (callbacks_.visibilityChanged)
      callbacks_.visibilityChanged();
  }

  void refreshFiles() {
    if (!isVisible() || !filesTab()) return;
    send("filebox-list", {}, [this](auto result) {
      if (!filesTab()) return;
      const auto next = result["files"].toArray();
      if (next == files_) return;
      files_ = next;
      rebuild();
    });
  }

  void refresh() {
    if (!isVisible() || refreshing_)
      return;
    if (filesTab()) {
      if (!transfers_.isEmpty()) checkTransfers();
      return;
    }
    refreshing_ = true;
    send("clipboard-state", {}, [this](auto state) {
      refreshing_ = false;
      if (state.contains("ring") && state != state_) {
        state_ = state;
        updateGroups();
        rebuild();
      }
    }, [this](auto) { refreshing_ = false; });
  }

protected:
  void dragEnterEvent(QDragEnterEvent *event) override {
    if (!filesTab() || event->source() == this || !(event->possibleActions() & Qt::CopyAction)) return;
    for (const auto &url : event->mimeData()->urls()) {
      if (url.isLocalFile() && QFileInfo(url.toLocalFile()).isFile()) {
        event->setDropAction(Qt::CopyAction);
        event->accept();
        return;
      }
    }
  }
  void dropEvent(QDropEvent *event) override {
    if (!filesTab() || event->source() == this || !(event->possibleActions() & Qt::CopyAction)) return;
    QStringList paths;
    for (const auto &url : event->mimeData()->urls())
      if (url.isLocalFile() && QFileInfo(url.toLocalFile()).isFile()) paths << url.toLocalFile();
    if (paths.isEmpty()) return;
    event->setDropAction(Qt::CopyAction);
    event->accept();
    search_->clear();
    hint_->setText(QString("正在上传 %1 个文件…").arg(paths.size()));
    for (const auto &path : paths)
      startTransfer("filebox-upload-start", {{"path", path}});
  }
  void paintEvent(QPaintEvent *) override {
    QPainter p(this);
    p.setRenderHint(QPainter::Antialiasing);
    p.setPen(QPen(QColor::fromRgba(colors_->border_specular.argb), 1));
    p.setBrush(QColor::fromRgba(colors_->surface_popover.argb));
    p.drawRoundedRect(QRectF(rect()).adjusted(.5, .5, -.5, -.5),
                      vitral::tokens::radius::kPopoverPanelPx, vitral::tokens::radius::kPopoverPanelPx);
  }
  void hideEvent(QHideEvent *event) override {
    ++session_; // Invalidate fetch/preview callbacks from this invocation.
    entityBar_->hide();
    entityEntry_ = {};
    ++entityGeneration_;
    busy_ = false;
    busyImageSha_.clear();
    refreshing_ = false;
    imageWaiters_.clear();
    invalidateOcr();
    clearSelection();
    pause_->setEnabled(true);
    files_ = {};
    if (filesTab()) rebuild();
    if (layer_)
      layer_->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityNone);
    previewImage_->clear();
    previewImage_->setMinimumSize(0, 0);
    previewImageKey_.clear();
    QWidget::hideEvent(event);
    if (callbacks_.visibilityChanged)
      callbacks_.visibilityChanged();
  }
  bool event(QEvent *event) override {
    if (event->type() == QEvent::KeyPress && eventFilter(this, event))
      return true;
    if (event->type() == QEvent::WindowDeactivate && !modalDepth_ && isVisible()) {
      QTimer::singleShot(0, this, [this] {
        // Keep the drop target available while the user selects files in another app.
        if (!filesTab() && isVisible() && !isActiveWindow() && !modalDepth_ && !QApplication::activePopupWidget())
          hide();
      });
    }
    return QWidget::event(event);
  }
  bool eventFilter(QObject *object, QEvent *event) override {
    if (object == search_ && event->type() == QEvent::InputMethod)
      composing_ = !static_cast<QInputMethodEvent *>(event)->preeditString().isEmpty();
    if (event->type() != QEvent::KeyPress || composing_)
      return QWidget::eventFilter(object, event);
    auto *key = static_cast<QKeyEvent *>(event);
    const auto mods = key->modifiers();
    const bool ctrl = mods == Qt::ControlModifier;
    const bool plain = mods == Qt::NoModifier;
    const int code = key->key();
    if (auto *chip = qobject_cast<QToolButton *>(object);
        plain && chip && entityBar_->isAncestorOf(chip) &&
        (code == Qt::Key_Return || code == Qt::Key_Enter || code == Qt::Key_Space)) {
      chip->click();
      return true;
    }
    if (code == Qt::Key_Escape) {
      if (!selectedIds_.isEmpty()) clearSelection();
      else hide();
    } else if (ctrl && code >= Qt::Key_1 && code <= Qt::Key_9) {
      const auto visible = visibleRows();
      const int index = code - Qt::Key_1;
      if (index < visible.size()) { list_->setCurrentRow(visible[index]); paste(); }
    } else if (code == Qt::Key_Up || code == Qt::Key_Down || code == Qt::Key_PageUp || code == Qt::Key_PageDown) {
      const int step = (code == Qt::Key_PageUp || code == Qt::Key_PageDown) ? std::max(1, list_->viewport()->height() / 86) : 1;
      const int direction = (code == Qt::Key_Up || code == Qt::Key_PageUp) ? -1 : 1;
      if (list_->count()) {
        list_->setCurrentRow(std::clamp(list_->currentRow() + direction * step, 0, list_->count() - 1));
        list_->scrollToItem(list_->currentItem());
      }
    } else if (plain && code == Qt::Key_Tab) {
      setCategory((category_ + 1) % chips_.size());
    } else if ((code == Qt::Key_Return || code == Qt::Key_Enter) && (plain || mods == Qt::ShiftModifier)) {
      if (selectedIds_.size() >= 2) mergePaste();
      else paste(mods == Qt::ShiftModifier ? TextMode::Plain : TextMode::Original);
    } else if (filesTab()) {
      return QWidget::eventFilter(object, event);
    } else if ((plain && code == Qt::Key_F3) || (plain && code == Qt::Key_Space && search_->text().isEmpty())) {
      togglePreview();
    } else if (ctrl && code == Qt::Key_C) {
      paste(TextMode::Original, true);
    } else if (ctrl && code == Qt::Key_O) {
      recognizeImage();
    } else if (ctrl && code == Qt::Key_P) {
      pin();
    } else if (ctrl && code == Qt::Key_E) {
      edit();
    } else if (plain && code == Qt::Key_Delete) {
      mutate("clipboard-delete");
    } else {
      if (object == list_ && !key->text().isEmpty() && !ctrl) {
        search_->setFocus();
        QApplication::sendEvent(search_, key);
        return true;
      }
      return QWidget::eventFilter(object, event);
    }
    key->accept();
    return true;
  }

private:
  static constexpr int FileCategory = 5;
  bool filesTab() const { return category_ == FileCategory; }

  void activateFile(const QJsonObject &file) {
    const auto path = file["local_path"].toString();
    if (QFileInfo(path).isFile()) {
      if (QDesktopServices::openUrl(QUrl::fromLocalFile(path))) hide();
      else hint_->setText("无法打开文件");
    } else if (!file.isEmpty()) {
      hint_->setText("正在下载到系统下载目录下的 Vitral 文件夹…");
      startTransfer("filebox-download-start", {{"id", file["id"]}});
    }
  }
  void startTransfer(const QString &command, const QJsonObject &args) {
    send(command, args, [this](auto result) {
      transfers_.insert(result["task_id"].toString());
    });
  }
  void checkTransfers() {
    refreshing_ = true;
    send("filebox-transfer-status", {}, [this](auto result) {
      refreshing_ = false;
      const auto tasks = result["tasks"].toArray();
      auto pending = transfers_;
      QString error;
      bool completed = false;
      for (const auto &value : tasks) {
        const auto task = value.toObject();
        const auto id = task["task_id"].toString();
        if (!pending.remove(id) || task["state"] == "running") continue;
        transfers_.remove(id);
        if (task["state"] == "completed") completed = true;
        else error = task["error"].toString("传输未完成");
      }
      transfers_.subtract(pending);
      if (!filesTab()) return;
      if (completed || !pending.isEmpty()) {
        hint_->setText(completed ? "传输完成" : "任务状态已更新");
        refreshFiles();
      }
      if (!error.isEmpty()) hint_->setText(error);
      else if (!transfers_.isEmpty()) hint_->setText(QString("正在传输 %1 个文件…").arg(transfers_.size()));
    }, [this](auto) { refreshing_ = false; transfers_.clear(); });
  }

  enum class TextMode { Original, Plain, SingleLine, Trimmed };
  static bool isWayland() { return QApplication::platformName().startsWith("wayland"); }
  static LayerShellQt::Window *configureLayer(QWidget *widget, const QString &scope) {
    if (!isWayland())
      return nullptr;
    widget->winId();
    auto *layer = LayerShellQt::Window::get(widget->windowHandle());
    layer->setLayer(LayerShellQt::Window::LayerOverlay);
    layer->setScope(scope);
    layer->setAnchors(LayerShellQt::Window::AnchorNone);
    layer->setExclusiveZone(0);
    layer->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityOnDemand);
    layer->setActivateOnShow(true);
    layer->setWantsToBeOnActiveScreen(true);
    layer->setCloseOnDismissed(true);
    return layer;
  }
  QToolButton *button(QHBoxLayout *layout, const QString &text, const QString &accessible,
                       std::function<void()> action) {
    auto *button = new QToolButton(this);
    button->setText(text);
    button->setAccessibleName(accessible);
    button->setToolTip(accessible);
    button->setCursor(Qt::PointingHandCursor);
    connect(button, &QToolButton::clicked, this, std::move(action));
    layout->addWidget(button);
    return button;
  }
  void send(QString command, QJsonObject args = {}, Reply reply = {}, Reply failed = {}) {
    QPointer<QuickPastePopup> guard(this);
    const auto session = session_;
    callbacks_.request(std::move(command), std::move(args), [guard, session, reply = std::move(reply), failed = std::move(failed)](auto result) {
      if (!guard || guard->session_ != session)
        return;
      if (result.contains("error")) {
        if (failed)
          failed(result);
        if (guard->isVisible())
          guard->hint_->setText(result["error"].toString());
        else
          guard->callbacks_.notice(result["error"].toString());
        return;
      }
      if (reply)
        reply(result);
    });
  }
  QJsonObject current() const {
    return list_->currentItem() ? list_->currentItem()->data(Qt::UserRole).toJsonObject() : QJsonObject();
  }
  void updateSelection() {
    if (selectionAnchorId_.isEmpty()) selectionAnchorId_ = current()["id"].toString();
    for (int i = 0; i < list_->count(); ++i) {
      auto *item = list_->item(i);
      const auto id = item->data(Qt::UserRole).toJsonObject()["id"].toString();
      item->setSelected(selectedIds_.isEmpty() ? item == list_->currentItem() : selectedIds_.contains(id));
    }
    selectionCount_->setText(QString("已选 %1 项").arg(selectedIds_.size()));
    selectionBar_->setVisible(selectedIds_.size() >= 2);
    mergeButton_->setEnabled(!busy_);
    refreshEntities();
  }
  void refreshEntities() {
    const auto entry = isVisible() && !filesTab() && selectedIds_.size() < 2 ? current() : QJsonObject();
    if (entry == entityEntry_) return;
    entityEntry_ = entry;
    const auto generation = ++entityGeneration_;
    entityBar_->hide();
    if (auto *old = entityBar_->takeWidget()) old->deleteLater();
    if (entry.isEmpty() || fieldKind_ == "password") return;
    const auto id = entry["id"].toString();
    if (id.isEmpty()) return;
    // Ignore intermediate rows while scrolling or filtering the history.
    QTimer::singleShot(90, this, [this, generation, id] {
      if (generation != entityGeneration_ || !isVisible()) return;
      send("clipboard-entities", {{"id", id}, {"field_kind", fieldKind_}},
           [this, generation](auto result) {
        if (generation != entityGeneration_ || !isVisible()) return;
        auto *body = new QWidget;
        auto *row = new QHBoxLayout(body);
        row->setContentsMargins(0, 0, 0, 0);
        for (const auto &item : result["entities"].toArray()) {
          const auto entity = item.toObject();
          const auto text = entity["original"].toString();
          if (text.isEmpty()) continue;
          const auto label = entity["label"].toString() + " " +
              fontMetrics().elidedText(text.simplified(), Qt::ElideMiddle, 170);
          auto *chip = button(row, QString(label).replace("&", "&&"), "粘贴" + label,
                              [this, generation, text] {
            if (generation != entityGeneration_ || busy_ || !isVisible()) return;
            const auto copyId = localCopyId();
            if (!callbacks_.writeTextToSystem(text, copyId)) {
              hint_->setText("无法写入剪贴板");
              return;
            }
            finishPaste(text, false, false, copyId);
          });
          chip->installEventFilter(this);
        }
        if (!row->count()) {
          delete body;
          return;
        }
        row->addStretch();
        entityBar_->setWidget(body);
        entityBar_->show();
      });
    });
  }
  void cancelMerge() {
    ++mergeGeneration_;
    if (merging_) { merging_ = false; busy_ = false; }
  }
  void clearSelection() {
    cancelMerge();
    selectedIds_.clear();
    selectionAnchorId_.clear();
    updateSelection();
  }
  QString localCopyId() const {
    return "local-" + QUuid::createUuid().toString(QUuid::WithoutBraces);
  }
  void mergePaste() {
    if (busy_ || selectedIds_.size() < 2) return;
    if (selectedIds_.size() > 64) { hint_->setText("一次最多合并 64 项，请减少选择"); return; }
    QJsonArray ids;
    for (const auto &id : selectedIds_) ids.append(id);
    busy_ = true;
    merging_ = true;
    const auto generation = ++mergeGeneration_;
    const auto session = session_;
    updateSelection();
    QPointer<QuickPastePopup> guard(this);
    callbacks_.request("clipboard-merge-paste", {{"ids", ids}, {"separator", "\n"}}, [this, guard, session, generation](auto result) {
      if (!guard || guard->session_ != session || guard->mergeGeneration_ != generation || !guard->isVisible()) return;
      merging_ = false;
      busy_ = false;
      updateSelection();
      if (result.contains("error")) { hint_->setText(result["error"].toString()); return; }
      const auto text = result["text"].toString();
      const auto copyId = localCopyId();
      if (!callbacks_.writeTextToSystem(text, copyId)) {
        hint_->setText("无法写入合并文本剪贴板");
        return;
      }
      finishPaste(text, false, true, copyId);
    });
  }
  void setCategory(int category) {
    const bool switched = filesTab() != (category == FileCategory);
    category_ = category;
    if (switched) {
      files_ = {};
      stack_->setCurrentWidget(list_);
      clearSelection();
      pause_->setVisible(!filesTab());
      clear_->setVisible(!filesTab());
      closeFiles_->setVisible(filesTab());
      groups_->setVisible(!filesTab() && groups_->count() > 1);
      search_->setPlaceholderText(filesTab() ? "搜索文件名或设备…" : "搜索历史 / 简码 / 文件名 / 识别文字 / 设备…");
    }
    for (int i = 0; i < chips_.size(); ++i)
      chips_[i]->setChecked(i == category);
    rebuild();
    if (filesTab()) refreshFiles();
    else if (switched) refresh();
  }
  void updateGroups() {
    const auto previous = groups_->currentData().toString();
    QSignalBlocker block(groups_);
    QStringList names;
    for (const auto &value : state_["ring"].toArray()) {
      const auto name = value.toObject()["group"].toString();
      if (!name.isEmpty() && !names.contains(name)) names << name;
    }
    names.sort(Qt::CaseInsensitive);
    groups_->clear();
    groups_->addItem("所有分组", "");
    for (const auto &name : names) groups_->addItem(name, name);
    groups_->setCurrentIndex(std::max(0, groups_->findData(previous)));
    groups_->setVisible(!filesTab() && !names.isEmpty());
  }
  void rebuild() {
    const auto selected = current()["id"].toString();
    const int oldRow = list_->currentRow();
    const int scroll = list_->verticalScrollBar()->value();
    const auto words = search_->text().split(QRegularExpression("\\s+", QRegularExpression::UseUnicodePropertiesOption), Qt::SkipEmptyParts);
    const auto group = groups_->currentData().toString();
    QStringList existingIds;
    for (const auto &value : state_["ring"].toArray()) existingIds.append(value.toObject()["id"].toString());
    selectedIds_.removeIf([&existingIds](const auto &id) { return !existingIds.contains(id); });
    QSignalBlocker block(list_);
    list_->setUpdatesEnabled(false);
    list_->clear();
    int selectedRow = -1;
    const auto entries = filesTab() ? files_ : state_["ring"].toArray();
    for (bool pinned : {true, false}) {
      if (filesTab() && pinned) continue;
      for (const auto &value : entries) {
        const auto entry = value.toObject();
        if (entry["pinned"].toBool() != pinned)
          continue;
        const bool image = vitral::quickpaste::isImage(entry);
        const bool link = !image && QRegularExpression("(?:https?://|www\\.)\\S+", QRegularExpression::CaseInsensitiveOption)
                                       .match(entry["content"].toString()).hasMatch();
        if ((category_ == 1 && !pinned) || (category_ == 2 && !image) ||
            (category_ == 3 && !link) || (category_ == 4 && (image || link)) ||
            (!filesTab() && !group.isEmpty() && group != entry["group"].toString()))
          continue;
        const auto haystack = QStringList{entry["file_name"].toString(), entry["sender_device_name"].toString(),
            entry["content"].toString(), entry["shortcut_code"].toString(),
            entry["source_device"].toString(), entry["group"].toString(), entry["media"].toObject()["source_name"].toString(),
            entry["media"].toObject()["ocr_text"].toString()}.join(' ');
        if (std::any_of(words.cbegin(), words.cend(), [&haystack](const auto &word) { return !haystack.contains(word, Qt::CaseInsensitive); }))
          continue;
        auto *item = new QListWidgetItem;
        item->setData(Qt::UserRole, entry);
        const auto details = vitral::quickpaste::metadata(entry);
        item->setData(Qt::UserRole + 2, details);
        item->setText(vitral::quickpaste::title(entry).left(200));
        item->setToolTip(details);
        list_->addItem(item);
        if (entry["id"].toString() == selected)
          selectedRow = list_->count() - 1;
      }
    }
    list_->setCurrentRow(selectedRow >= 0 ? selectedRow : std::clamp(oldRow, 0, std::max(0, list_->count() - 1)));
    if (current()["id"].toString() != selected) invalidateOcr();
    updateSelection();
    list_->verticalScrollBar()->setValue(scroll);
    list_->setUpdatesEnabled(true);
    updateBadges();
    if (filesTab()) {
      if (!transfers_.isEmpty()) {
        hint_->setText(QString("正在传输 %1 个文件…").arg(transfers_.size()));
        return;
      }
      hint_->setText(list_->count() ? "点击或按 Enter 下载或打开 · 本地文件可拖出 · 拖入文件即可上传"
                                    : "没有匹配的文件 · 拖入文件即可上传");
      return;
    }
    hint_->setText(!ocrId_.isEmpty() ? "正在识字…" : list_->count() ? QString("%1 条 · Enter 粘贴 · Shift+Enter 纯文本 · Ctrl/Shift+点击 多选 · F3 预览").arg(list_->count())
                                : "没有匹配的记录");
    if (stack_->currentWidget() == preview_) renderPreview();
  }
  QList<int> visibleRows() const {
    QList<int> rows;
    for (int i = 0; i < list_->count() && rows.size() < 9; ++i) {
      const auto rect = list_->visualItemRect(list_->item(i));
      if (rect.intersects(list_->viewport()->rect())) rows << i;
    }
    return rows;
  }
  void updateBadges() {
    const auto rows = visibleRows();
    for (int i = 0; i < list_->count(); ++i) {
      const int badge = rows.indexOf(i) + 1;
      if (list_->item(i)->data(Qt::UserRole + 1).toInt() != badge)
        list_->item(i)->setData(Qt::UserRole + 1, badge);
    }
  }
  void setPaused(bool paused) {
    paused_ = paused;
    pause_->setText(paused ? "已暂停" : "暂停");
    pause_->setProperty("paused", paused);
    pause_->style()->unpolish(pause_);
    pause_->style()->polish(pause_);
  }
  void togglePaused() {
    const bool paused = !paused_;
    pause_->setEnabled(false);
    send("clipboard-set-paused", {{"paused", paused}}, [this, paused](auto) {
      setPaused(paused);
      pause_->setEnabled(true);
      refresh();
    }, [this](auto) { pause_->setEnabled(true); });
  }
  int execDialog(QDialog &dialog) {
    ++modalDepth_;
    configureLayer(&dialog, "vitral-quick-paste-dialog");
    const int result = dialog.exec();
    --modalDepth_;
    if (isVisible()) { activateWindow(); search_->setFocus(); }
    return result;
  }
  void clearUnpinned() {
    QMessageBox dialog(QMessageBox::Question, "清空剪贴板", "清空所有未置顶记录？此操作无法撤销。",
                       QMessageBox::Cancel | QMessageBox::Yes, this);
    dialog.setDefaultButton(QMessageBox::Cancel);
    dialog.button(QMessageBox::Yes)->setText("清空未置顶");
    if (execDialog(dialog) == QMessageBox::Yes)
      send("clipboard-clear-unpinned", {}, [this](auto) { refresh(); });
  }
  void mutate(const QString &command, QJsonObject args = {}) {
    const auto entry = current();
    if (entry.isEmpty()) return;
    args.insert("id", entry["id"]);
    send(command, args, [this](auto) { refresh(); });
  }
  void pin() { if (!current().isEmpty()) mutate(current()["pinned"].toBool() ? "clipboard-unpin" : "clipboard-pin"); }
  void edit() {
    const auto entry = current();
    if (entry.isEmpty() || vitral::quickpaste::isImage(entry)) return;
    QDialog dialog(this);
    dialog.setWindowTitle("编辑剪贴板文本");
    dialog.resize(520, 340);
    auto *layout = new QVBoxLayout(&dialog);
    auto *text = new QPlainTextEdit(entry["content"].toString(), &dialog);
    layout->addWidget(text);
    auto *buttons = new QDialogButtonBox(QDialogButtonBox::Save | QDialogButtonBox::Cancel, &dialog);
    connect(buttons, &QDialogButtonBox::accepted, &dialog, &QDialog::accept);
    connect(buttons, &QDialogButtonBox::rejected, &dialog, &QDialog::reject);
    layout->addWidget(buttons);
    if (execDialog(dialog) == QDialog::Accepted)
      send("clipboard-edit", {{"id", entry["id"]}, {"content", text->toPlainText()}}, [this](auto) { refresh(); });
  }
  void inputAttribute(bool group) {
    const auto entry = current();
    if (entry.isEmpty()) return;
    QInputDialog dialog(this);
    dialog.setWindowTitle(group ? "设置分组" : "设置置顶简码");
    dialog.setLabelText(group ? "分组名称（留空移除）" : "置顶简码（留空移除）");
    dialog.setTextValue(entry[group ? "group" : "shortcut_code"].toString());
    if (execDialog(dialog) == QDialog::Accepted) {
      auto value = dialog.textValue().trimmed();
      send(group ? "clipboard-set-group" : "clipboard-pin",
           {{"id", entry["id"]}, {group ? "group" : "shortcut_code", value.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(value)}},
           [this](auto) { refresh(); });
    }
  }

  void ensureImage(QJsonObject entry, std::function<void(QJsonObject)> ready) {
    if (QFileInfo::exists(vitral::quickpaste::imagePath(entry))) { ready(entry); return; }
    hint_->setText("正在拉取原图…");
    const auto sha = entry["media"].toObject()["sha256"].toString();
    auto &waiters = imageWaiters_[sha];
    waiters.append([entry, ready = std::move(ready)](auto blob) mutable {
      auto media = entry["media"].toObject();
      media.insert("blob_path", blob["blob_path"]);
      media.insert("thumb_path", blob["thumb_path"]);
      entry.insert("media", media);
      ready(entry);
    });
    if (waiters.size() > 1) return;
    const auto session = session_;
    QPointer<QuickPastePopup> guard(this);
    callbacks_.request("clipboard-fetch-blob", {{"sha256", sha}}, [guard, session, sha](auto blob) {
      if (!guard || session != guard->session_ || !guard->isVisible()) return;
      const auto callbacks = guard->imageWaiters_.take(sha);
      if (blob.contains("error")) {
        guard->clearImageBusy(sha);
        if (guard->current()["media"].toObject()["sha256"].toString() == sha) {
          guard->invalidateOcr();
          guard->hint_->setText("拉取原图失败：" + blob["error"].toString());
        }
        return;
      }
      for (const auto &callback : callbacks) {
        if (!guard || session != guard->session_ || !guard->isVisible()) return;
        callback(blob);
      }
      if (guard) guard->refresh();
    });
  }
  void clearImageBusy(const QString &sha) {
    if (busyImageSha_ == sha) {
      busy_ = false;
      busyImageSha_.clear();
    }
  }
  void promoteImage(const QJsonObject &image, std::function<void(QJsonObject)> ready) {
    const auto sha = image["media"].toObject()["sha256"].toString();
    send("clipboard-promote", {{"id", image["id"]}}, [this, image, sha, ready = std::move(ready)](auto promoted) mutable {
      if (promoted["id"].toString().isEmpty()) { clearImageBusy(sha); return; }
      if (!QFileInfo::exists(vitral::quickpaste::imagePath(promoted)))
        promoted.insert("media", image["media"]);
      ready(promoted);
    }, [this, sha](auto) { clearImageBusy(sha); });
  }
  void paste(TextMode mode = TextMode::Original, bool copyOnly = false) {
    if (filesTab()) { activateFile(current()); return; }
    const auto entry = current();
    if (entry.isEmpty() || busy_) return;
    busy_ = true;
    if (vitral::quickpaste::isImage(entry)) {
      busyImageSha_ = entry["media"].toObject()["sha256"].toString();
      ensureImage(entry, [this, copyOnly](auto image) {
        promoteImage(image, [this, copyOnly](auto promoted) {
          if (!callbacks_.writeImageToSystem(promoted)) {
            clearImageBusy(promoted["media"].toObject()["sha256"].toString());
            hint_->setText("无法写入图片剪贴板");
            return;
          }
          finishPaste({}, copyOnly, true, promoted["id"].toString());
        });
      });
    } else {
      const auto write = [this, mode, copyOnly](const QJsonObject &promoted) {
        auto text = promoted["content"].toString();
        if (mode == TextMode::SingleLine) text = text.simplified();
        else if (mode == TextMode::Trimmed) text = text.trimmed();
        const bool html = mode == TextMode::Original && promoted["kind"].toString() == "html" &&
                          !promoted["html_content"].toString().isEmpty();
        const bool transformed = mode == TextMode::SingleLine || mode == TextMode::Trimmed;
        const auto copyId = transformed ? localCopyId() : promoted["id"].toString();
        if (!(html ? callbacks_.writeEntryToSystem(promoted)
                   : callbacks_.writeTextToSystem(text, copyId))) {
          busy_ = false;
          hint_->setText("无法写入文本剪贴板");
          return;
        }
        finishPaste(text, copyOnly, html, copyId);
      };
      if (entry["kind"].toString() == "html") {
        send("clipboard-promote", {{"id", entry["id"]}, {"as_plain_text", mode != TextMode::Original}},
             [this, write](auto promoted) {
               if (promoted["id"].toString().isEmpty()) {
                 busy_ = false;
                 hint_->setText("提升剪贴板记录失败：返回条目缺少 ID");
                 return;
               }
               write(promoted);
             }, [this](auto) { busy_ = false; });
      } else {
        write(entry);
      }
    }
  }
  void finishPaste(const QString &text, bool copyOnly, bool forwardClipboard, const QString &copyId) {
    const auto openedIcId = openedIcId_;
    hide(); // Unmap and release layer-shell's keyboard grab before restoring input.
    if (copyOnly) return;
    const auto session = session_;
    QTimer::singleShot(30, this, [this, text, forwardClipboard, copyId, openedIcId, session] {
      if (session != session_ || isVisible()) return;
      // Fcitx increments its editor epoch on focus changes. Read the restored epoch.
      send("panel-state", {}, [this, text, forwardClipboard, copyId, openedIcId, session](auto state) {
        if (session != session_ || isVisible()) return;
        editor_ = state["editor"].toInt(-1);
        if (state["active"].toBool() && !state["sensitive"].toBool() && !openedIcId.isEmpty() &&
            state["ic_id"].toString() == openedIcId && editor_ >= 0) {
          if (forwardClipboard && !callbacks_.systemClipboardMatches(copyId)) {
            callbacks_.notice("剪贴板已变化，已取消自动粘贴");
            return;
          }
          send(forwardClipboard ? "forward-paste" : "commit-text",
               forwardClipboard ? QJsonObject{{"editor", editor_}} : QJsonObject{{"editor", editor_}, {"text", text}, {"clipboard_commit", true}});
        } else {
          callbacks_.notice("剪贴板已就绪，按 Ctrl+V 粘贴");
        }
      });
    });
  }
  void togglePreview() {
    if (stack_->currentWidget() == preview_) { invalidateOcr(); stack_->setCurrentWidget(list_); return; }
    if (current().isEmpty()) return;
    stack_->setCurrentWidget(preview_);
    renderPreview();
  }
  void renderPreview() {
    const auto entry = current();
    const bool image = vitral::quickpaste::isImage(entry);
    const auto media = entry["media"].toObject();
    previewMeta_->setText(vitral::quickpaste::metadata(entry) + "\n" + media["source_name"].toString() + "  " +
        media["source_url"].toString() + "\n" + QDateTime::fromMSecsSinceEpoch(entry["timestamp_ms"].toInteger()).toString("yyyy-MM-dd HH:mm:ss"));
    const auto ocrText = media["ocr_text"].toString();
    previewText_->setVisible(!image || !ocrText.isEmpty());
    previewImage_->setVisible(image);
    ocrButton_->setVisible(image);
    ocrButton_->setEnabled(image && ocrId_.isEmpty());
    ocrButton_->setText(ocrId_.isEmpty() ? "OCR 识字" : "正在识字…");
    copyOcrButton_->setVisible(image && !ocrText.isEmpty());
    previewText_->setPlainText(image ? ocrText : entry["content"].toString());
    if (!image) { previewText_->setPlainText(entry["content"].toString()); return; }
    const auto imageKey = entry["id"].toString() + ":" + vitral::quickpaste::imagePath(entry);
    if (imageKey == previewImageKey_ && !previewImage_->pixmap().isNull()) return;
    previewImage_->clear();
    previewImage_->setMinimumSize(0, 0);
    ensureImage(entry, [this, id = entry["id"].toString()](auto ready) {
      if (stack_->currentWidget() != preview_ || current()["id"].toString() != id) return;
      QPixmap pixmap(vitral::quickpaste::imagePath(ready));
      previewImageKey_ = id + ":" + vitral::quickpaste::imagePath(ready);
      previewImage_->setPixmap(pixmap);
      previewImage_->setMinimumSize(pixmap.size());
    });
  }
  void invalidateOcr() {
    ++ocrGeneration_;
    ocrId_.clear();
    ocrButton_->setEnabled(true);
    ocrButton_->setText("OCR 识字");
  }
  void recognizeImage() {
    const auto entry = current();
    if (!vitral::quickpaste::isImage(entry) || !ocrId_.isEmpty()) return;
    stack_->setCurrentWidget(preview_);
    ocrId_ = entry["id"].toString();
    const auto id = ocrId_;
    const auto session = session_;
    const auto generation = ++ocrGeneration_;
    hint_->setText("正在识字…");
    renderPreview();
    QPointer<QuickPastePopup> guard(this);
    ensureImage(entry, [guard, id, session, generation](auto) {
      if (!guard || guard->session_ != session || guard->ocrGeneration_ != generation ||
          !guard->isVisible() || guard->current()["id"].toString() != id) return;
      guard->hint_->setText("正在识字…");
      guard->callbacks_.request("clipboard-ocr-image", {{"id", id}}, [guard, id, session, generation](auto result) {
        if (!guard || guard->session_ != session || guard->ocrGeneration_ != generation ||
            !guard->isVisible() || guard->current()["id"].toString() != id) return;
        guard->ocrId_.clear();
        guard->ocrButton_->setEnabled(true);
        guard->ocrButton_->setText("OCR 识字");
        if (result.contains("error")) {
          guard->hint_->setText("OCR 识字失败：" + result["error"].toString());
          return;
        }
        guard->state_ = result["state"].toObject();
        guard->updateGroups();
        guard->rebuild();
        if (guard->current()["id"].toString() == id) {
          guard->renderPreview();
          guard->hint_->setText(result["text"].toString().isEmpty() ? "没有识别到文字" : "识字完成 · 可复制识别文字");
        }
      });
    });
  }
  void copyOcrText() {
    const auto text = current()["media"].toObject()["ocr_text"].toString();
    if (text.isEmpty()) return;
    if (!callbacks_.writeTextToSystem(text, localCopyId())) {
      hint_->setText("无法复制识别文字");
      return;
    }
    hint_->setText("已复制识别文字");
  }
  void saveImage() {
    const auto entry = current();
    QPointer<QuickPastePopup> guard(this);
    hide();
    // Static QFileDialog uses the desktop portal on Wayland.
    const auto path = QFileDialog::getSaveFileName(this, "另存图片", "vitral-image.png", "PNG 图片 (*.png)");
    if (!guard) return;
    if (!path.isEmpty())
      send("clipboard-export-image", {{"sha256", entry["media"].toObject()["sha256"]}, {"dest_path", path}},
           [this](auto) { callbacks_.notice("图片已保存"); });
  }
  void copyImageFile() {
    if (busy_) return;
    const auto entry = current();
    if (entry.isEmpty() || !vitral::quickpaste::isImage(entry)) return;
    busy_ = true;
    busyImageSha_ = entry["media"].toObject()["sha256"].toString();
    ensureImage(entry, [this](auto image) {
      promoteImage(image, [this](auto promoted) {
        if (callbacks_.writeImageFileUriToSystem(promoted, vitral::quickpaste::imagePath(promoted))) hide();
        else {
          clearImageBusy(promoted["media"].toObject()["sha256"].toString());
          hint_->setText("无法复制图片文件");
        }
      });
    });
  }
  void dragCurrent() {
    const auto entry = current();
    if (entry.isEmpty()) return;
    if (vitral::quickpaste::isImage(entry) && !QFileInfo::exists(vitral::quickpaste::imagePath(entry))) {
      ensureImage(entry, [this](auto) { hint_->setText("原图已就绪，请再次拖出"); });
      return; // A drag must begin with a live pointer serial, never a late network callback.
    }
    auto *mime = new QMimeData;
    std::unique_ptr<QTemporaryDir> exportDirectory;
    if (filesTab()) {
      const auto path = entry["local_path"].toString();
      if (!QFileInfo(path).isFile()) { delete mime; hint_->setText("先点击下载，再拖出文件"); return; }
      mime->setUrls({QUrl::fromLocalFile(path)});
    } else if (vitral::quickpaste::isImage(entry)) {
      QFile file(vitral::quickpaste::imagePath(entry));
      if (!file.open(QIODevice::ReadOnly)) { delete mime; return; }
      const auto bytes = file.readAll();
      const auto root = QStandardPaths::writableLocation(QStandardPaths::TempLocation) + "/vitral-drag";
      const QFileInfo rootInfo(root);
      if (rootInfo.isSymLink() || (rootInfo.exists() && (!rootInfo.isDir() || rootInfo.ownerId() != getuid())) ||
          !QDir().mkpath(root) || !QFile::setPermissions(root, QFileDevice::ReadOwner | QFileDevice::WriteOwner | QFileDevice::ExeOwner)) {
        delete mime;
        return;
      }
      exportDirectory = std::make_unique<QTemporaryDir>(root + "/XXXXXX");
      if (!exportDirectory->isValid()) { delete mime; return; }
      // A private random directory and basename prevent traversal and symlink overwrite.
      auto name = QFileInfo(entry["media"].toObject()["source_name"].toString()).fileName();
      if (name.isEmpty() || name == "." || name == "..") name = "vitral-image.png";
      name = QFileInfo(name).completeBaseName().left(100) + ".png";
      const auto path = exportDirectory->filePath(name);
      QSaveFile output(path);
      if (!output.open(QIODevice::WriteOnly) || output.write(bytes) != bytes.size() || !output.commit()) { delete mime; return; }
      mime->setData("image/png", bytes);
      mime->setUrls({QUrl::fromLocalFile(path)});
    } else {
      mime->setText(entry["content"].toString());
    }
    auto *drag = new QDrag(this);
    drag->setMimeData(mime);
    ++modalDepth_;
    drag->exec(Qt::CopyAction);
    --modalDepth_;
    if (exportDirectory) {
      // URI consumers may open the file after the DnD protocol has completed.
      auto retained = std::shared_ptr<QTemporaryDir>(exportDirectory.release());
      QTimer::singleShot(60000, qApp, [retained] {});
    }
    if (isVisible() && !isActiveWindow()) hide();
  }
  void contextMenu(QPoint point) {
    if (filesTab()) return;
    auto *item = list_->itemAt(point);
    if (!item) return;
    list_->setCurrentItem(item);
    const bool image = vitral::quickpaste::isImage(current());
    QMenu menu(this);
    auto add = [&menu](const QString &name, std::function<void()> action) { menu.addAction(name, std::move(action)); };
    if (!image) {
      if (current()["kind"].toString() == "html") add("粘贴 HTML", [this] { paste(); });
      add("粘贴纯文本", [this] { paste(TextMode::Plain); });
      add("合并为单行粘贴", [this] { paste(TextMode::SingleLine); });
      add("去除首尾空白粘贴", [this] { paste(TextMode::Trimmed); });
    } else {
      add("OCR 识字", [this] { recognizeImage(); });
      add("以图片文件方式复制", [this] { copyImageFile(); });
      add("另存图片为…", [this] { saveImage(); });
    }
    menu.addSeparator();
    add(current()["pinned"].toBool() ? "取消置顶" : "置顶", [this] { pin(); });
    add("设置置顶简码…", [this] { inputAttribute(false); });
    add("设置分组…", [this] { inputAttribute(true); });
    if (!image) add("编辑文本…", [this] { edit(); });
    add("删除此条", [this] { mutate("clipboard-delete"); });
    ++modalDepth_;
    menu.exec(list_->viewport()->mapToGlobal(point));
    --modalDepth_;
    if (isVisible()) search_->setFocus();
  }

  Callbacks callbacks_;
  const vitral::tokens::ThemePalette *colors_ = &vitral::tokens::kDarkTheme;
  QPointer<LayerShellQt::Window> layer_;
  QLineEdit *search_ = nullptr;
  QComboBox *groups_ = nullptr;
  QToolButton *pause_ = nullptr, *clear_ = nullptr, *closeFiles_ = nullptr;
  QJsonArray files_;
  QSet<QString> transfers_;
  QList<QToolButton *> chips_;
  vitral::quickpaste::HistoryList *list_ = nullptr;
  vitral::quickpaste::EntryDelegate *delegate_ = nullptr;
  QStackedWidget *stack_ = nullptr;
  QScrollArea *preview_ = nullptr, *entityBar_ = nullptr;
  QJsonObject entityEntry_;
  QString fieldKind_;
  quint64 entityGeneration_ = 0;
  QWidget *previewBody_ = nullptr;
  QLabel *previewMeta_ = nullptr, *previewImage_ = nullptr, *hint_ = nullptr;
  QPlainTextEdit *previewText_ = nullptr;
  QToolButton *ocrButton_ = nullptr, *copyOcrButton_ = nullptr, *mergeButton_ = nullptr;
  QWidget *selectionBar_ = nullptr;
  QLabel *selectionCount_ = nullptr;
  QJsonObject state_;
  QHash<QString, QList<std::function<void(QJsonObject)>>> imageWaiters_;
  QString previewImageKey_, openedIcId_, busyImageSha_;
  QStringList selectedIds_;
  QString selectionAnchorId_, ocrId_;
  quint64 session_ = 0;
  quint64 ocrGeneration_ = 0;
  quint64 mergeGeneration_ = 0;
  int category_ = 0, editor_ = -1, modalDepth_ = 0;
  bool paused_ = false, refreshing_ = false, busy_ = false, composing_ = false, merging_ = false;
};
