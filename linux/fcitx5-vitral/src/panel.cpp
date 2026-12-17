#include "clipboard.hpp"
#include "quick_paste.hpp"
#include "vitral_tokens.hpp"
#include <KWayland/Client/connection_thread.h>
#include <KWayland/Client/plasmawindowmanagement.h>
#include <KWayland/Client/registry.h>
#include <KWindowEffects>
#include <KWindowInfo>
#include <KX11Extras>
#include <LayerShellQt/Window>
#include <QApplication>
#include <QClipboard>
#include <QCryptographicHash>
#include <QDBusInterface>
#include <QDBusPendingCallWatcher>
#include <QDBusPendingReply>
#include <QDateTime>
#include <QEasingCurve>
#include <QElapsedTimer>
#include <QFontMetrics>
#include <QFile>
#include <QGraphicsOpacityEffect>
#include <QHBoxLayout>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QMenu>
#include <QMimeData>
#include <QMouseEvent>
#include <QPainter>
#include <QPainterPath>
#include <QPointer>
#include <QProcess>
#include <QPropertyAnimation>
#include <QPushButton>
#include <QScreen>
#include <QSet>
#include <QSettings>
#include <QStyle>
#include <QStyleHints>
#include <QStandardPaths>
#include <QTemporaryFile>
#include <QTimer>
#include <QToolButton>
#include <QVBoxLayout>
#include <QWindow>
#include <climits>
#include <cmath>

using namespace vitral::tokens;
using Reply = std::function<void(QJsonObject)>;

namespace {
QColor qcol(const RgbaColor &c, double alphaScale = 1.0) {
  QColor color = QColor::fromRgba(c.argb);
  if (alphaScale < 1.0)
    color.setAlphaF(std::clamp(color.alphaF() * alphaScale, 0.0, 1.0));
  return color;
}
} // namespace

class Ink : public QWidget {
public:
  explicit Ink(QWidget *parent) : QWidget(parent) {
    setFixedSize(316, 166);
    setAccessibleName("手写区");
    setCursor(Qt::CrossCursor);
    clock_.start();
    fadeTimer_.setInterval(24);
    connect(&fadeTimer_, &QTimer::timeout, this, [this] {
      const qint64 now = clock_.elapsed();
      bool anyLeft = false;
      for (int i = strokes_.size() - 1; i >= 0; --i) {
        if (continuous_ && strokes_[i].finishedMs >= 0 &&
            now - strokes_[i].finishedMs >=
                handwriting::kSuperimposedInkFadeOutMs) {
          strokes_.removeAt(i);
        } else if (strokes_[i].finishedMs >= 0) {
          anyLeft = true;
        }
      }
      if (!continuous_ || !anyLeft)
        fadeTimer_.stop();
      update();
    });
  }

  std::function<void(QJsonArray)> send;

  void setPaletteColors(const ThemePalette *palette) {
    colors_ = palette;
    update();
  }

  void setContinuous(bool continuous) {
    continuous_ = continuous;
    clear();
  }

  void clear() {
    strokes_.clear();
    points_ = {};
    fadeTimer_.stop();
    update();
  }

protected:
  void mousePressEvent(QMouseEvent *e) override {
    if (e->button() != Qt::LeftButton)
      return;
    strokes_.append(Stroke{QPolygonF{}, -1});
    points_ = {};
    point(e);
  }

  void mouseMoveEvent(QMouseEvent *e) override {
    if (e->buttons() & Qt::LeftButton)
      point(e);
  }

  void mouseReleaseEvent(QMouseEvent *e) override {
    if (e->button() != Qt::LeftButton)
      return;
    point(e);
    if (!strokes_.isEmpty())
      strokes_.last().finishedMs = clock_.elapsed();
    if (continuous_ && !fadeTimer_.isActive())
      fadeTimer_.start();
    if (send && !points_.isEmpty())
      send(points_);
    update();
  }

  void paintEvent(QPaintEvent *) override {
    QPainter p(this);
    p.setRenderHint(QPainter::Antialiasing);

    // Recessed frosted writing surface
    const QRectF r = QRectF(rect()).adjusted(1, 1, -1, -1);
    p.setPen(QPen(qcol(colors_->border_specular, 0.8), 1.0));
    p.setBrush(qcol(colors_->surface_key_function));
    p.drawRoundedRect(r, 12, 12);

    // Subtle dashed 田字格 guide lines
    QPen guidePen(qcol(colors_->text_secondary, 0.22), 1.0, Qt::DashLine);
    p.setPen(guidePen);
    const qreal cx = r.center().x();
    const qreal cy = r.center().y();
    p.drawLine(QPointF(r.left() + 14, cy), QPointF(r.right() - 14, cy));
    p.drawLine(QPointF(cx, r.top() + 14), QPointF(cx, r.bottom() - 14));

    // Empty-state hint
    if (strokes_.isEmpty()) {
      p.setPen(qcol(colors_->text_secondary, 0.72));
      QFont f = font();
      f.setPointSizeF(9.5);
      p.setFont(f);
      p.drawText(r, Qt::AlignCenter,
                 continuous_ ? "在此原位叠写或横向连写"
                             : "在此手写生僻字（支持慢写补笔）");
      return;
    }

    // Strokes with 420ms fade-out in continuous mode
    const qint64 now = clock_.elapsed();
    const QColor baseInk = qcol(colors_->ink_stroke_primary);
    for (const auto &s : strokes_) {
      double alpha = 1.0;
      if (continuous_ && s.finishedMs >= 0) {
        const double elapsed = static_cast<double>(now - s.finishedMs);
        alpha = std::clamp(
            1.0 - elapsed / handwriting::kSuperimposedInkFadeOutMs, 0.0, 1.0);
      }
      if (alpha <= 0.01)
        continue;
      QColor strokeColor = baseInk;
      strokeColor.setAlphaF(alpha);
      p.setPen(QPen(strokeColor, handwriting::kStrokeWidthPx, Qt::SolidLine,
                    Qt::RoundCap, Qt::RoundJoin));
      if (s.poly.size() == 1)
        p.drawPoint(s.poly.first());
      else
        p.drawPolyline(s.poly);
    }
  }

private:
  struct Stroke {
    QPolygonF poly;
    qint64 finishedMs = -1;
  };

  void point(QMouseEvent *e) {
    if (strokes_.isEmpty())
      return;
    auto pos = e->position();
    strokes_.last().poly.append(pos);
    const auto scale = std::max(width(), height());
    points_.append(QJsonObject{{"x", pos.x() / scale},
                               {"y", pos.y() / scale},
                               {"timestamp_ms", clock_.elapsed()}});
    update();
  }

  QList<Stroke> strokes_;
  QElapsedTimer clock_;
  QTimer fadeTimer_;
  QJsonArray points_;
  const ThemePalette *colors_ = &kDarkTheme;
  bool continuous_ = false;
};

class Panel : public QWidget {
public:
  Panel()
      : bus_("dev.vitral.IME", "/dev/vitral/IME", "dev.vitral.IME",
             QDBusConnection::sessionBus()) {
    const bool isWayland = QApplication::platformName().startsWith("wayland");
    Qt::WindowFlags flags = Qt::FramelessWindowHint | Qt::WindowStaysOnTopHint |
                            Qt::WindowDoesNotAcceptFocus;
    if (!isWayland)
      flags |= Qt::Tool;
    setWindowFlags(flags);
    setAttribute(Qt::WA_ShowWithoutActivating);
    setAttribute(Qt::WA_TranslucentBackground);

    auto *layout = new QVBoxLayout(this);
    layout->setContentsMargins(10, 7, 10, 7);
    layout->setSpacing(6);
    layout->setSizeConstraint(QLayout::SetFixedSize);

    // Top status/toolbar capsule row (never changes height on collapsed hover)
    tools_ = new QHBoxLayout;
    tools_->setSpacing(4);
    tools_->setContentsMargins(0, 0, 0, 0);
    layout->addLayout(tools_);

    logo_ = makeButton(tools_, "展开或收起工具栏", "vitral-logo", [this] {
      expanded_ = !expanded_;
      if (!expanded_) {
        editing_ = false;
        if (board_->isVisible()) {
          board_->hide();
          ++generation_;
          request("set-preedit", {{"text", ""}});
        }
        quickPaste_->hide();
      }
      refreshToolbar();
    });
    lang_ = makeButton(tools_, "切换中英文", "lang-toggle",
                       [this] { request("toggle-language"); });

    extras_ = {
        makeButton(tools_, "剪贴板", "paste",
                   [this] {
                     if (quickPaste_->isVisible()) {
                       quickPaste_->hide();
                       refreshToolbar();
                     } else {
                       clipboard();
                     }
                   }),
        makeButton(tools_, "单字查音", "pen",
                   [this] {
                     if (board_->isVisible() && !continuous_) {
                       closeHandwriting();
                     } else {
                       handwriting(false);
                     }
                   }),
        makeButton(tools_, "连续手写", "draw",
                   [this] {
                     if (board_->isVisible() && continuous_) {
                       closeHandwriting();
                     } else {
                       handwriting(true);
                     }
                   }),
        makeButton(tools_, "句尾纠错", "retro",
                   [this] { request("retroactive-fix"); }),
        makeButton(tools_, "手机协同输入", "continuum",
                   [this] { request("continuum-assist"); }),
        makeButton(tools_, "选区 AI · 优先翻译", "translate",
                   [this] { request("translate-selection"); }),
        makeButton(tools_, "选区 AI · 润色、精简、正式、纠错", "polish",
                   [this] { request("polish-selection"); }),
        makeButton(
            tools_, "录音笔", "mic",
            [] { QProcess::startDetached("vitral-desktop", {"--recorder"}); }),
        makeButton(tools_, "管理中心", "settings",
                   [] { QProcess::startDetached("vitral-desktop", {}); })};

    edit_ = makeButton(tools_, "自定义状态栏", "plus", [this] {
      editing_ = true;
      refreshToolbar();
    });
    done_ = makeButton(tools_, "完成自定义", "ok", [this] {
      editing_ = false;
      refreshToolbar();
    });

    // Subtle non-jumping caption strip (visible only when expanded)
    captionLabel_ = new QLabel(this);
    captionLabel_->setObjectName("caption");
    captionLabel_->setAlignment(Qt::AlignCenter);
    captionLabel_->hide();
    layout->addWidget(captionLabel_);
    clipboardNoticeTimer_.setSingleShot(true);
    connect(&clipboardNoticeTimer_, &QTimer::timeout, this, [this] {
      clipboardNotice_.clear();
      refreshToolbar();
      poll();
    });

    inboxNotice_ = new QPushButton(this);
    inboxNotice_->setObjectName("primaryBtn");
    inboxNotice_->setCursor(Qt::PointingHandCursor);
    inboxNotice_->hide();
    layout->addWidget(inboxNotice_);
    inboxNoticeTimer_.setSingleShot(true);
    connect(&inboxNoticeTimer_, &QTimer::timeout, this, [this] {
      inboxNotice_->hide();
      poll();
    });
    connect(inboxNotice_, &QPushButton::clicked, this, [this] {
      if (QProcess::startDetached("vitral-desktop", {"--inbox"})) {
        inboxNoticeTimer_.stop();
        inboxNotice_->hide();
        poll();
      } else {
        inboxNotice_->setText("无法打开收件箱，点击重试");
      }
    });

    auto saved = preferences_.value("tools/pinned").toStringList();
    for (auto *button : extras_) {
      button->setContextMenuPolicy(Qt::CustomContextMenu);
      connect(button, &QWidget::customContextMenuRequested, this,
              [this, button](QPoint pos) { customizeToolbar(button, pos); });
    }
    for (auto &id : saved)
      for (auto *button : extras_)
        if (id == button->objectName() && !pinned_.contains(button))
          pinned_.append(button);

    // ================= HANDWRITING BOARD =================
    board_ = new QWidget(this);
    auto *body = new QVBoxLayout(board_);
    body->setContentsMargins(2, 4, 2, 2);
    body->setSpacing(8);

    auto *boardHead = new QHBoxLayout;
    boardHead->setSpacing(4);
    lookupModeBtn_ = new QPushButton("单字查音", board_);
    lookupModeBtn_->setFocusPolicy(Qt::NoFocus);
    lookupModeBtn_->setObjectName("segBtn");
    lookupModeBtn_->setCheckable(true);
    connect(lookupModeBtn_, &QPushButton::clicked, this,
            [this] { handwriting(false); });

    contModeBtn_ = new QPushButton("连续手写", board_);
    contModeBtn_->setFocusPolicy(Qt::NoFocus);
    contModeBtn_->setObjectName("segBtn");
    contModeBtn_->setCheckable(true);
    connect(contModeBtn_, &QPushButton::clicked, this,
            [this] { handwriting(true); });

    boardHead->addWidget(lookupModeBtn_);
    boardHead->addWidget(contModeBtn_);
    boardHead->addStretch();
    makeButton(boardHead, "关闭手写", "close", [this] { closeHandwriting(); });
    body->addLayout(boardHead);

    ink_ = new Ink(board_);
    body->addWidget(ink_);

    auto *choiceWrap = new QWidget(board_);
    choices_ = new QHBoxLayout(choiceWrap);
    choices_->setContentsMargins(0, 0, 0, 0);
    choices_->setSpacing(5);
    body->addWidget(choiceWrap);

    auto *controls = new QHBoxLayout;
    controls->setSpacing(6);
    auto *clearBtn = new QPushButton("清空", board_);
    clearBtn->setObjectName("ghostBtn");
    clearBtn->setFocusPolicy(Qt::NoFocus);
    connect(clearBtn, &QPushButton::clicked, this,
            [this] { handwriting(continuous_); });
    controls->addWidget(clearBtn);

    hwHintLabel_ = new QLabel("点击候选直接上屏", board_);
    hwHintLabel_->setObjectName("mutedHint");
    controls->addWidget(hwHintLabel_, 1, Qt::AlignCenter);

    confirmHwBtn_ = new QPushButton("确认上屏", board_);
    confirmHwBtn_->setObjectName("primaryBtn");
    confirmHwBtn_->setFocusPolicy(Qt::NoFocus);
    connect(confirmHwBtn_, &QPushButton::clicked, this, [this] {
      ++inkRevision_;
      confirmHwBtn_->setEnabled(false);
      ink_->setEnabled(false);
      request("hw-confirm", {}, [this, rev = generation_](auto r) {
        if (rev != generation_)
          return;
        confirmHwBtn_->setEnabled(true);
        ink_->setEnabled(true);
        if (r.contains("error")) {
          hwHintLabel_->setText("请先写字再确认");
          return;
        }
        commit(r["commit_text"].toString());
        handwriting(continuous_);
      });
    });
    controls->addWidget(confirmHwBtn_);
    body->addLayout(controls);

    quickPaste_ = new QuickPastePopup(this, {
        [this](QString command, QJsonObject args, QuickPastePopup::Reply reply) {
          request(std::move(command), std::move(args), std::move(reply));
        },
        [this](const QString &text, const QString &id) {
          return applyClipboardState({{"current_copy", QJsonObject{
              {"id", id}, {"kind", "text"}, {"content", text},
              {"timestamp_ms", QDateTime::currentMSecsSinceEpoch()}}}},
              clipboardRevision_, true);
        },
        [this](const QJsonObject &entry) {
          return applyClipboardState({{"current_copy", entry}}, clipboardRevision_, true);
        },
        [this](const QJsonObject &entry) {
          return applyClipboardState({{"current_copy", entry}}, clipboardRevision_, true);
        },
        [this](const QJsonObject &entry, const QString &path) {
          return applyClipboardState({{"current_copy", entry}}, clipboardRevision_, true, path);
        },
        [this](const QString &copyId) { return systemClipboardMatches(copyId); },
        [this](const QString &message) {
          clipboardNotice_ = message;
          clipboardNoticeTimer_.start(3500);
          idle_.restart();
          setFaded(false);
          refreshToolbar();
          poll();
        },
        [this] { refreshToolbar(); }
    });
    layout->addWidget(board_);
    board_->hide();

    ink_->send = [this](auto points) {
      const auto rev = generation_;
      const auto ink = ++inkRevision_;
      request("hw-push-stroke", {{"points", points}, {"pen_up", true}},
              [this, rev, ink](auto res) {
                if (rev != generation_ || ink != inkRevision_) return;
                candidates(res);
                if (continuous_ && res["slots"].toArray().size() > 1)
                  refineHandwriting(rev, ink);
              });
    };

    opacity_ = new QGraphicsOpacityEffect(this);
    opacity_->setOpacity(1.0);
    setGraphicsEffect(opacity_);
    fadeAnim_ = new QPropertyAnimation(opacity_, "opacity", this);
    fadeAnim_->setDuration(motion::kDurationStandardMs);
    fadeAnim_->setEasingCurve(QEasingCurve::OutCubic);

    applyTheme("system");
    winId();
    if (QApplication::platformName().startsWith("wayland")) {
      if (auto *connection =
              KWayland::Client::ConnectionThread::fromApplication(this)) {
        auto *registry = new KWayland::Client::Registry(this);
        connect(registry,
                &KWayland::Client::Registry::plasmaWindowManagementAnnounced,
                this, [this, registry](quint32 name, quint32 version) {
                  windows_ = registry->createPlasmaWindowManagement(
                      name, version, registry);
                });
        registry->create(connection);
        registry->setup();
      }
      layer_ = LayerShellQt::Window::get(windowHandle());
      layer_->setAnchors(
          LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorBottom) |
          LayerShellQt::Window::AnchorRight);
      layer_->setScope("vitral-status");
      layer_->setLayer(LayerShellQt::Window::LayerTop);
      layer_->setKeyboardInteractivity(
          LayerShellQt::Window::KeyboardInteractivityNone);
      layer_->setActivateOnShow(false);
      layer_->setCloseOnDismissed(false);
      layer_->setWantsToBeOnActiveScreen(true);
      layer_->setExclusiveZone(0);
    }
    KWindowEffects::enableBlurBehind(windowHandle(), true);
    idle_.start();
    connect(&timer_, &QTimer::timeout, this, [this] { poll(); });
    timer_.start(500);
    connect(&clipboardTimer_, &QTimer::timeout, this, [this] {
      pollClipboardService(false);
      if (clipboardActivity_.elapsed() >= 15000 && clipboardTimer_.interval() != 1500)
        clipboardTimer_.setInterval(1500);
    });
    activateClipboard();
    watchSyncEvents();
    pollClipboardService(true);
    auto *cloudTimer = new QTimer(this);
    connect(cloudTimer, &QTimer::timeout, this, [this] {
      pollClipboardService(true);
    });
    cloudTimer->start(10000);
    lanClipboardNotification_.setSingleShot(true);
    connect(&lanClipboardNotification_, &QTimer::timeout, this, [this] {
      activateClipboard();
      const auto revision = clipboardRevision_;
      request("quick-paste-state", {}, [this, revision](auto state) {
        applyClipboardState(state, revision);
      });
      quickPaste_->refresh();
    });
    bus_.connection().connect("dev.vitral.IME", "/dev/vitral/IME",
                              "dev.vitral.IME", "ClipboardChanged",
                              &lanClipboardNotification_, SLOT(start()));
    if (QApplication::platformName() == "wayland")
      waylandClipboard_ = std::make_unique<WaylandClipboard>(
          [this](ClipboardCapture capture) { copied(std::move(capture)); });
    connect(QApplication::clipboard(), &QClipboard::dataChanged, this, [this] {
      if (waylandClipboard_ && waylandClipboard_->available())
        return;
      captureQtClipboard();
    });
    if (!waylandClipboard_ || !waylandClipboard_->available())
      captureQtClipboard();
    poll();
  }

  ~Panel() override {
    // Destroy the popup while its callbacks and clipboard bridge are still alive.
    delete quickPaste_;
    quickPaste_ = nullptr;
  }

protected:
  bool eventFilter(QObject *object, QEvent *event) override {
    if (auto *button = qobject_cast<QToolButton *>(object)) {
      if (event->type() == QEvent::Enter) {
        if (captionLabel_->isVisible() && clipboardNotice_.isEmpty())
          captionLabel_->setText(button->accessibleName());
      } else if (event->type() == QEvent::Leave) {
        updateCaptionDefault();
      }
    }
    return QWidget::eventFilter(object, event);
  }

  void enterEvent(QEnterEvent *) override {
    idle_.restart();
    setFaded(false);
    reposition();
    update();
  }

  void paintEvent(QPaintEvent *) override {
    QPainter p(this);
    p.setRenderHint(QPainter::Antialiasing);
    const QRectF r = QRectF(rect()).adjusted(0.75, 0.75, -0.75, -0.75);
    const qreal rad =
        (board_->isVisible() || quickPaste_->isVisible() || expanded_)
            ? static_cast<qreal>(radius::kPopoverPanelPx)
            : std::min(r.height() / 2.0,
                       static_cast<qreal>(radius::kDesktopStatusCapsulePx));

    p.setPen(Qt::NoPen);
    p.setBrush(qcol(colors_->surface_panel));
    p.drawRoundedRect(r, rad, rad);

    // Subtle specular glass rim
    p.setPen(QPen(qcol(colors_->border_specular), 1.0));
    p.setBrush(Qt::NoBrush);
    p.drawRoundedRect(r, rad, rad);

    // Top inner sheen
    QPainterPath clip;
    clip.addRoundedRect(r.adjusted(1, 1, -1, -1), std::max(0.0, rad - 1),
                        std::max(0.0, rad - 1));
    p.setClipPath(clip);
    QColor sheen =
        colors_ == &kDarkTheme ? QColor(255, 255, 255, 26) : QColor(255, 255, 255, 160);
    p.setPen(QPen(sheen, 1.0));
    p.drawLine(QPointF(r.left() + rad * 0.5, r.top() + 1.2),
               QPointF(r.right() - rad * 0.5, r.top() + 1.2));
  }

private:
  void setFaded(bool faded) {
    if (faded_ == faded)
      return;
    faded_ = faded;
    fadeAnim_->stop();
    fadeAnim_->setStartValue(opacity_->opacity());
    fadeAnim_->setEndValue(faded_ ? motion::kDesktopIdleOpacity : 1.0);
    fadeAnim_->start();
  }

  void updateCaptionDefault() {
    if (!captionLabel_->isVisible())
      return;
    if (!clipboardNotice_.isEmpty())
      captionLabel_->setText(clipboardNotice_);
    else if (editing_)
      captionLabel_->setText("点击图标固定或移除 · 点 ✓ 完成");
    else if (board_->isVisible())
      captionLabel_->setText(continuous_ ? "连续手写 · 原位叠写或横向连写"
                                         : "单字查音 · 注全拼与小鹤双拼码");
    else if (quickPaste_->isVisible())
      captionLabel_->setText("点击条目直接粘贴 · 星标置顶免淘汰");
    else
      captionLabel_->setText("Vitral 快捷工具 · 右键图标可固定");
  }

  QIcon toolIcon(const QString &kind, const QColor &tint) const {
    QPixmap pix(28, 28);
    pix.fill(Qt::transparent);
    QPainter p(&pix);
    p.setRenderHint(QPainter::Antialiasing);
    p.setPen(QPen(tint, typography::kToolbarIconStrokeWidthPx, Qt::SolidLine,
                  Qt::RoundCap, Qt::RoundJoin));
    p.setBrush(Qt::NoBrush);

    if (kind == "vitral-logo") {
      p.drawPolygon(QPolygonF{{4, 6}, {14, 23}, {24, 6}, {14, 12.5}});
    } else if (kind == "paste") {
      p.drawRoundedRect(QRectF(6.5, 6.5, 15, 17.5), 3, 3);
      p.drawRoundedRect(QRectF(10, 4, 8, 4.5), 1.8, 1.8);
      p.drawLine(QPointF(10, 13.5), QPointF(18, 13.5));
      p.drawLine(QPointF(10, 17.5), QPointF(15.5, 17.5));
    } else if (kind == "pen") {
      p.drawEllipse(QPointF(12, 12), 6.5, 6.5);
      p.drawLine(QPointF(17, 17), QPointF(23, 23));
      p.drawLine(QPointF(9.5, 12), QPointF(14.5, 12));
    } else if (kind == "draw") {
      p.drawPolygon(QPolygonF{{5, 22}, {7.5, 15.5}, {18.5, 4.5}, {23, 9}, {12, 20}});
      p.drawLine(QPointF(15.5, 7.5), QPointF(20, 12));
      p.drawLine(QPointF(15, 23), QPointF(23.5, 23));
    } else if (kind == "retro") {
      p.drawLine(5, 9, 11, 4);
      p.drawLine(5, 9, 11, 14);
      p.drawLine(5, 9, 17, 9);
      p.drawArc(QRectF(10, 9, 13, 13), -90 * 16, 180 * 16);
      p.drawLine(17, 22, 6, 22);
    } else if (kind == "continuum") {
      p.drawRoundedRect(QRectF(7, 3, 14, 22), 3, 3);
      p.drawLine(12, 21, 16, 21);
      p.drawPolyline(QPolygonF{{10, 12}, {13, 15}, {18, 9}});
    } else if (kind == "translate") {
      p.drawLine(QPointF(4, 7), QPointF(15, 7));
      p.drawLine(QPointF(9.5, 4), QPointF(9.5, 7));
      p.drawLine(QPointF(13, 7), QPointF(5.5, 18.5));
      p.drawLine(QPointF(6.5, 10.5), QPointF(13.5, 17.5));
      p.drawPolyline(QPolygonF{{15.5, 23}, {19.5, 12.5}, {23.5, 23}});
      p.drawLine(QPointF(17, 19.5), QPointF(22, 19.5));
    } else if (kind == "polish") {
      p.drawPolygon(QPolygonF{{12.5, 4.5},
                              {15, 11},
                              {21.5, 13.5},
                              {15, 16},
                              {12.5, 22.5},
                              {10, 16},
                              {3.5, 13.5},
                              {10, 11}});
      p.drawLine(QPointF(22, 4), QPointF(22, 8.5));
      p.drawLine(QPointF(19.8, 6.2), QPointF(24.2, 6.2));
    } else if (kind == "mic") {
      p.drawRoundedRect(QRectF(10.5, 4, 7, 12), 3.5, 3.5);
      p.drawArc(QRectF(7, 8, 14, 12), 180 * 16, 180 * 16);
      p.drawLine(QPointF(14, 20), QPointF(14, 24));
      p.drawLine(QPointF(10.5, 24), QPointF(17.5, 24));
    } else if (kind == "settings") {
      p.drawEllipse(QPointF(14, 14), 3.2, 3.2);
      p.drawEllipse(QPointF(14, 14), 7.2, 7.2);
      for (int i = 0; i < 8; ++i) {
        const double ang = i * M_PI / 4.0;
        p.drawLine(QPointF(14 + 7.2 * std::cos(ang), 14 + 7.2 * std::sin(ang)),
                   QPointF(14 + 10.2 * std::cos(ang), 14 + 10.2 * std::sin(ang)));
      }
    } else if (kind == "trash") {
      p.drawLine(QPointF(6, 8), QPointF(22, 8));
      p.drawLine(QPointF(10.5, 5), QPointF(17.5, 5));
      p.drawRoundedRect(QRectF(8, 8, 12, 15), 2, 2);
      p.drawLine(QPointF(12, 12), QPointF(12, 19));
      p.drawLine(QPointF(16, 12), QPointF(16, 19));
    } else if (kind == "close") {
      p.drawLine(QPointF(8, 8), QPointF(20, 20));
      p.drawLine(QPointF(8, 20), QPointF(20, 8));
    } else if (kind == "ok") {
      p.drawPolyline(QPolygonF{{6, 14.5}, {11.5, 20}, {22, 8}});
    } else if (kind == "plus") {
      p.drawLine(QPointF(7, 14), QPointF(21, 14));
      p.drawLine(QPointF(14, 7), QPointF(14, 21));
    } else if (kind == "pin" || kind == "pin-filled") {
      if (kind == "pin-filled")
        p.setBrush(tint);
      p.drawPolygon(QPolygonF{{10, 5}, {18, 5}, {16.5, 12}, {20, 16}, {8, 16}, {11.5, 12}});
      p.drawLine(QPointF(14, 16), QPointF(14, 23.5));
    }
    return QIcon(pix);
  }

  void applyTheme(const QString &setting) {
    const auto system = QApplication::styleHints()->colorScheme();
    const bool dark =
        setting == "dark" ||
        (setting == "system" &&
         (system == Qt::ColorScheme::Dark ||
          (system == Qt::ColorScheme::Unknown &&
           QApplication::palette().window().color().lightness() < 128)));
    auto *colors = dark ? &kDarkTheme : &kLightTheme;
    if (colors_ == colors && themeApplied_)
      return;
    colors_ = colors;
    themeApplied_ = true;

    ink_->setPaletteColors(colors_);
    quickPaste_->setPaletteColors(colors_);

    const auto cssColor = [](const RgbaColor &c) {
      return QString::fromUtf8(c.css.data());
    };
    const QString textPrimary = cssColor(colors->text_primary);
    const QString textSecondary = cssColor(colors->text_secondary);
    const QString accentPrimary = cssColor(colors->accent_primary);
    const QString accentSoft = cssColor(colors->accent_soft);
    const QString accentText = cssColor(colors->accent_text);
    const QString keyPrimary = cssColor(colors->surface_key_primary);
    const QString keyFunc = cssColor(colors->surface_key_function);
    const QString border = cssColor(colors->border_specular);
    const QString popover = cssColor(colors->surface_popover);

    setStyleSheet(
        QString(
            "QLabel{color:%1;font-size:12px;}"
            "QLabel#caption{color:%2;font-size:11px;padding:1px 4px;}"
            "QLabel#mutedHint{color:%2;font-size:11px;}"
            "QToolButton{color:%1;background:transparent;border:1px solid transparent;border-radius:9px;padding:4px;}"
            "QToolButton:hover{background:%4;border-color:%8;}"
            "QToolButton[active=\"true\"]{background:%4;color:%5;border-color:%3;}"
            "QToolButton#lang-toggle{min-width:26px;font-weight:700;font-size:12px;padding:3px 7px;border-radius:9px;}"
            "QToolButton#lang-toggle[zh=\"true\"]{background:%4;color:%5;}"
            "QToolButton#lang-toggle[zh=\"false\"]{background:%6;color:%1;}"
            "QToolButton#candBtn{padding:5px 9px;border-radius:9px;background:%7;border:1px solid %8;font-size:14px;}"
            "QToolButton#candBtn:hover{background:%4;color:%5;border-color:%3;}"
            "QPushButton#segBtn{color:%2;background:%7;border:1px solid transparent;border-radius:8px;padding:4px 10px;font-size:12px;font-weight:500;}"
            "QPushButton#segBtn:checked{color:%5;background:%4;border-color:%3;font-weight:600;}"
            "QPushButton#ghostBtn{color:%1;background:%6;border:1px solid %8;border-radius:8px;padding:4px 11px;font-size:12px;}"
            "QPushButton#ghostBtn:hover{background:%4;color:%5;}"
            "QPushButton#primaryBtn{color:#ffffff;background:%3;border:1px solid transparent;border-radius:8px;padding:4px 12px;font-size:12px;font-weight:600;}"
            "QPushButton#primaryBtn:hover{background:%5;color:#0b1019;}"
            "QToolTip{color:%1;background:%9;border:1px solid %8;border-radius:6px;padding:4px 7px;}"
            "QScrollBar:vertical{width:5px;background:transparent;}"
            "QScrollBar::handle:vertical{background:%8;border-radius:2px;min-height:20px;}"
            "QScrollBar::add-line:vertical,QScrollBar::sub-line:vertical{height:0;}")
            .arg(textPrimary, textSecondary, accentPrimary, accentSoft,
                 accentText, keyPrimary, keyFunc, border, popover));

    refreshToolbar();
    update();
  }

  QToolButton *makeButton(QHBoxLayout *layout, QString label, QString kind,
                          std::function<void()> click) {
    auto *b = new QToolButton(this);
    b->setObjectName(kind);
    b->setAccessibleName(label);
    b->setToolTip(label);
    b->installEventFilter(this);
    b->setFocusPolicy(Qt::NoFocus);
    b->setCursor(Qt::PointingHandCursor);
    if (kind == "lang-toggle") {
      b->setText("中");
      b->setProperty("zh", true);
    } else {
      b->setIconSize(QSize(20, 20));
    }
    connect(b, &QToolButton::clicked, this,
            [this, b, click = std::move(click)] {
              idle_.restart();
              setFaded(false);
              if (editing_ && extras_.contains(b)) {
                if (!pinned_.removeOne(b))
                  pinned_.append(b);
                saveToolbar();
              } else {
                click();
              }
            });
    layout->addWidget(b);
    return b;
  }

  void refreshButtonIcons() {
    const QColor normalTint = qcol(colors_->text_primary, 0.88);
    const QColor accentTint = qcol(colors_->accent_text);

    auto applyIcon = [&](QToolButton *b, bool active) {
      if (!b || b == lang_)
        return;
      b->setProperty("active", active);
      b->style()->unpolish(b);
      b->style()->polish(b);
      const QColor tint =
          (active || b == logo_) ? accentTint : normalTint;
      QIcon icon = toolIcon(b->objectName(), tint);
      if (editing_ && extras_.contains(b)) {
        auto pix = icon.pixmap(28, 28);
        QPainter paint(&pix);
        paint.setRenderHint(QPainter::Antialiasing);
        const bool isPinned = pinned_.contains(b);
        paint.setBrush(isPinned ? QColor(239, 68, 68) : QColor(16, 185, 129));
        paint.setPen(Qt::NoPen);
        paint.drawEllipse(15, 15, 12, 12);
        paint.setPen(QPen(Qt::white, 1.8, Qt::SolidLine, Qt::RoundCap));
        paint.drawLine(18, 21, 24, 21);
        if (!isPinned)
          paint.drawLine(21, 18, 21, 24);
        paint.end();
        icon = QIcon(pix);
      }
      b->setIcon(icon);
    };

    applyIcon(logo_, expanded_);
    for (auto *b : extras_) {
      bool active = false;
      if (b->objectName() == "paste")
        active = quickPaste_->isVisible();
      else if (b->objectName() == "pen")
        active = board_->isVisible() && !continuous_;
      else if (b->objectName() == "draw")
        active = board_->isVisible() && continuous_;
      applyIcon(b, active);
    }
    applyIcon(edit_, false);
    applyIcon(done_, editing_);
    for (auto *b : board_->findChildren<QToolButton *>())
      if (!b->objectName().isEmpty() && b->objectName() != "candBtn")
        applyIcon(b, false);
  }

  void refreshToolbar() {
    captionLabel_->setVisible(expanded_ || board_->isVisible() ||
                              quickPaste_->isVisible() || !clipboardNotice_.isEmpty());
    updateCaptionDefault();

    int index = 2;
    for (auto *button : pinned_) {
      tools_->removeWidget(button);
      tools_->insertWidget(index++, button);
    }
    for (auto *button : extras_) {
      button->setVisible(expanded_ || pinned_.contains(button));
    }
    edit_->setVisible(expanded_ && !editing_);
    done_->setVisible(expanded_ && editing_);
    refreshButtonIcons();
    reposition();
  }

  void customizeToolbar(QToolButton *button, QPoint pos) {
    QMenu menu;
    bool pinned = pinned_.contains(button);
    auto *toggle =
        menu.addAction(pinned ? tr("从状态栏移除") : tr("固定到状态栏"));
    auto *earlier = menu.addAction(tr("向前移动"));
    earlier->setEnabled(pinned_.indexOf(button) > 0);
    auto *selected = menu.exec(button->mapToGlobal(pos));
    if (selected == toggle) {
      if (pinned)
        pinned_.removeOne(button);
      else
        pinned_.append(button);
    } else if (selected == earlier) {
      int i = pinned_.indexOf(button);
      pinned_.swapItemsAt(i, i - 1);
    } else
      return;
    saveToolbar();
  }

  void saveToolbar() {
    QStringList ids;
    for (auto *b : pinned_)
      ids.append(b->objectName());
    preferences_.setValue("tools/pinned", ids);
    refreshToolbar();
  }

  void request(QString cmd, QJsonObject args = {}, Reply reply = {}) {
    int editor = args.contains("editor") ? args["editor"].toInt(-1) : editor_;
    if (cmd == "commit-text" || cmd == "forward-paste" || cmd == "set-preedit" ||
        cmd == "toggle-language" || cmd == "translate-selection" ||
        cmd == "polish-selection" || cmd == "retroactive-fix" ||
        cmd == "continuum-assist")
      args.insert("editor", editor);
    auto pending = bus_.asyncCall(
        "Command", cmd,
        QString::fromUtf8(QJsonDocument(args).toJson(QJsonDocument::Compact)));
    auto *w = new QDBusPendingCallWatcher(pending, this);
    connect(w, &QDBusPendingCallWatcher::finished, this,
            [this, w, reply, cmd, editor] {
              QDBusPendingReply<QString> r = *w;
              w->deleteLater();
              if (r.isError()) {
                if (cmd == "quick-paste-state")
                  clipboardSyncing_ = false;
                if (cmd == "panel-state") {
                  polling_ = false;
                  hide();
                } else
                  setToolTip(r.error().message());
                if (reply && (cmd.startsWith("clipboard-") || cmd == "panel-state" ||
                              (cmd == "hw-confirm" && editor == editor_)))
                  reply({{"error", r.error().message()}});
                return;
              }
              if (reply && (cmd == "panel-state" ||
                            cmd == "quick-paste-state" ||
                            cmd.startsWith("clipboard-") || editor == editor_))
                reply(QJsonDocument::fromJson(r.value().toUtf8()).object());
            });
  }

  QString systemCopyId_, lastAppliedSha256_, localCopySha256_, localSourceDevice_;
  QString lastAppliedPixelSha256_, lastAppliedHtmlSha256_;
  QString pasteCopyId_, observedCopyId_;
  bool pasteViaWayland_ = false;
  quint64 clipboardRevision_ = 0;
  quint64 localCopySerial_ = 0, lastAppliedLocalCopySerial_ = 0;
  bool clipboardSyncing_ = false;
  bool clipboardPolling_ = false, cloudPolling_ = false;
  qint64 appliedCopyAt_ = 0;
  qint64 lastAppliedAtMs_ = 0;
  qint64 localCopyAt_ = 0;
  qint64 pendingCopyAt_ = 0;
  QString localCopyText_;
  bool localCopyImage_ = false, localCopyFile_ = false;

  static QString clipboardSha(const QByteArray &bytes) {
    return QString::fromLatin1(
        QCryptographicHash::hash(bytes, QCryptographicHash::Sha256).toHex());
  }

  static QString clipboardPixelSha(const QImage &image) {
    const auto rgba = image.convertToFormat(QImage::Format_RGBA8888);
    if (rgba.isNull())
      return {};
    QCryptographicHash hash(QCryptographicHash::Sha256);
    hash.addData(QByteArray::number(rgba.width()) + "x" + QByteArray::number(rgba.height()) + ":");
    for (int row = 0; row < rgba.height(); ++row)
      hash.addData(QByteArrayView(reinterpret_cast<const char *>(rgba.constScanLine(row)),
                                 qsizetype(rgba.width()) * 4));
    return QString::fromLatin1(hash.result().toHex());
  }

  static QByteArray normalizedPng(const QByteArray &bytes, QImage &decoded) {
    if (bytes.isEmpty() || bytes.size() > ClipboardByteLimit)
      return {};
    decoded = QImage::fromData(bytes);
    if (decoded.isNull())
      return {};
    if (bytes.startsWith(QByteArray::fromHex("89504e470d0a1a0a")))
      return bytes;
    QByteArray png;
    QBuffer buffer(&png);
    if (!buffer.open(QIODevice::WriteOnly) || !decoded.save(&buffer, "PNG") ||
        png.size() > ClipboardByteLimit)
      return {};
    return png;
  }

  void captureQtClipboard() {
    const auto *mime = QApplication::clipboard()->mimeData();
    if (!mime)
      return;
    ClipboardCapture capture;
    capture.timestampMs = mime->formats().isEmpty() ? 0 : QDateTime::currentMSecsSinceEpoch();
    capture.copyId = QString::fromUtf8(mime->data("application/x-vitral-copy-id"));
    capture.sensitive = mime->hasFormat("x-kde-passwordManagerHint");
    for (const auto &format : mime->formats()) {
      if (format.startsWith("application/x-vitral-copy-id-"))
        capture.copyId = QString::fromUtf8(QByteArray::fromHex(
            format.mid(QString("application/x-vitral-copy-id-").size()).toLatin1()));
    }
    if (!capture.copyId.isEmpty()) {
      copied(std::move(capture));
      return;
    }
    for (const auto &format : {"image/png", "image/webp", "image/jpeg", "image/bmp"}) {
      if (!mime->hasFormat(format))
        continue;
      capture.kind = ClipboardCapture::Kind::ImageBytes;
      capture.mime = format;
      capture.bytes = mime->data(format);
      copied(std::move(capture));
      return;
    }
    if (mime->hasImage()) {
      auto image = qvariant_cast<QImage>(mime->imageData());
      if (image.isNull())
        image = qvariant_cast<QPixmap>(mime->imageData()).toImage();
      capture.kind = ClipboardCapture::Kind::ImageBytes;
      capture.mime = "image/png";
      QBuffer buffer(&capture.bytes);
      if (!image.isNull() && buffer.open(QIODevice::WriteOnly))
        image.save(&buffer, "PNG");
    } else if (!clipboardImageFile(mime->urls(), capture) && mime->hasText()) {
      capture.kind = ClipboardCapture::Kind::Text;
      capture.text = mime->text();
      const auto html = mime->html();
      if (!capture.text.isEmpty() && !html.isEmpty() && html.toUtf8().size() <= ClipboardHtmlByteLimit) {
        capture.kind = ClipboardCapture::Kind::Html;
        capture.html = html;
      }
    }
    copied(std::move(capture));
  }

  void rememberLocalSource(const QJsonObject &state, qint64 stamp, bool image) {
    auto entries = state["ring"].toArray();
    entries.append(state["current_copy"]);
    for (const auto &value : entries) {
      const auto entry = value.toObject();
      if (entry["timestamp_ms"].toInteger() != stamp ||
          (entry["kind"].toString() == "image") != image)
        continue;
      const auto device = entry["source_device"].toString();
      if (!device.isEmpty())
        localSourceDevice_ = device;
      if (image && localCopyAt_ == stamp)
        localCopySha256_ = entry["media"].toObject()["sha256"].toString();
      return;
    }
  }

  void copied(ClipboardCapture capture) {
    activateClipboard();
    ++clipboardRevision_;
    observedCopyId_ = capture.copyId;
    if (capture.copyId != pasteCopyId_) pasteCopyId_.clear();
    const auto stamp = capture.timestampMs;
    if (!capture.copyId.isEmpty()) {
      pendingCopyAt_ = 0;
      systemCopyId_ = capture.copyId;
      return;
    }
    if (capture.kind == ClipboardCapture::Kind::Empty ||
        ((capture.kind == ClipboardCapture::Kind::Text || capture.kind == ClipboardCapture::Kind::Html) && capture.text.isEmpty())) {
      if (stamp)
        pendingCopyAt_ = stamp;
      return;
    }
    const bool image = capture.kind == ClipboardCapture::Kind::ImageBytes ||
                       capture.kind == ClipboardCapture::Kind::ImageFile;
    QByteArray png;
    QImage decoded;
    if (image) {
      if (capture.kind == ClipboardCapture::Kind::ImageFile) {
        QFile file(capture.filePath);
        if (!file.open(QIODevice::ReadOnly) || file.size() > ClipboardByteLimit)
          return;
        png = normalizedPng(file.read(ClipboardByteLimit + 1), decoded);
      } else {
        png = normalizedPng(capture.bytes, decoded);
      }
      if (png.isEmpty())
        return;
    }
    const auto sha = clipboardSha(image ? png : capture.text.toUtf8());
    const auto htmlSha = capture.kind == ClipboardCapture::Kind::Html ? clipboardSha(capture.html.toUtf8()) : QString();
    const auto pixelSha = image ? clipboardPixelSha(decoded) : QString();
    const auto sinceApplied = QDateTime::currentMSecsSinceEpoch() - lastAppliedAtMs_;
    const bool imageLoopGuard = lastAppliedAtMs_ > 0 &&
        ((sinceApplied >= 0 && sinceApplied <= 2000) ||
         localCopySerial_ == lastAppliedLocalCopySerial_);
    // Klipper can re-own the selection without preserving Vitral's MIME marker.
    const bool textLoopGuard = lastAppliedAtMs_ > 0 && sinceApplied >= 0 && sinceApplied <= 1500;
    if ((sha == lastAppliedSha256_ && (image || (textLoopGuard &&
         (capture.kind != ClipboardCapture::Kind::Html || htmlSha == lastAppliedHtmlSha256_)))) ||
        (image && !pixelSha.isEmpty() && imageLoopGuard && pixelSha == lastAppliedPixelSha256_)) {
      pendingCopyAt_ = 0;
      return;
    }
    if (capture.kind == ClipboardCapture::Kind::Text && systemCopyId_.isEmpty() && localCopySerial_ == 0 &&
        preferences_.value("clipboard/text").toString() == capture.text) {
      systemCopyId_ = preferences_.value("clipboard/id").toString();
      if (!systemCopyId_.isEmpty()) {
        localCopyAt_ = 0;
        pendingCopyAt_ = 0;
        lastAppliedSha256_ = sha;
        return;
      }
    }
    const auto revision = clipboardRevision_;
    pendingCopyAt_ = stamp;
    const auto recordLocal = [this, revision, stamp, image, sha, text = capture.text,
                              fromFile = capture.kind == ClipboardCapture::Kind::ImageFile](const QJsonObject &state) {
      if (revision != clipboardRevision_) return false;
      pendingCopyAt_ = 0;
      if (state["skipped"].toBool() || state.contains("error")) return false;
      // Only an accepted capture becomes the local synchronization baseline.
      lastAppliedSha256_.clear();
      lastAppliedPixelSha256_.clear();
      lastAppliedHtmlSha256_.clear();
      lastAppliedAtMs_ = 0;
      ++localCopySerial_;
      localCopyAt_ = stamp;
      localCopyImage_ = image;
      localCopyFile_ = fromFile;
      localCopySha256_ = sha;
      localCopyText_ = image ? QString() : text;
      return true;
    };
    if (!image) {
      const bool html = capture.kind == ClipboardCapture::Kind::Html && !capture.html.trimmed().isEmpty() &&
                        capture.html.toUtf8().size() <= ClipboardHtmlByteLimit;
      QJsonObject payload{{"kind", html ? "html" : "text"}, {"content", capture.text},
                          {"mime_type", html ? "text/html" : "text/plain"}, {"timestamp_ms", stamp}};
      if (html) payload.insert("html_content", capture.html);
      request("clipboard-push",
              {{"sensitive", capture.sensitive}, {"payload", payload}},
              [this, stamp, revision, recordLocal](auto state) {
                if (!recordLocal(state)) return;
                rememberLocalSource(state, stamp, false);
                applyClipboardState(state, revision);
              });
      return;
    }
    const bool fromFile = capture.kind == ClipboardCapture::Kind::ImageFile;
    std::shared_ptr<QTemporaryFile> upload;
    auto path = capture.filePath;
    if (!fromFile) {
      auto directory = QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation);
      if (directory.isEmpty())
        directory = QStandardPaths::writableLocation(QStandardPaths::TempLocation);
      upload = std::make_shared<QTemporaryFile>(directory + "/vitral-clip-upload-XXXXXX.png");
      if (!upload->open() ||
          !upload->setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner) ||
          upload->write(png) != png.size() || !upload->flush())
        return;
      path = upload->fileName();
      upload->close();
    }
    request("clipboard-push-image",
            {{"file_path", path}, {"source_name", fromFile ? QFileInfo(path).fileName() : "clipboard.png"},
             {"source_url", capture.sourceUrl}, {"timestamp_ms", stamp},
             {"from_file_drop", fromFile}, {"sensitive", capture.sensitive}},
            [this, upload, stamp, revision, recordLocal](auto state) {
              // The shared QTemporaryFile also removes uploads on D-Bus errors or shutdown.
              if (upload)
                upload->remove();
              if (!recordLocal(state)) return;
              rememberLocalSource(state, stamp, true);
              applyClipboardState(state, revision);
            });
  }

  void syncClipboard() {
    if (clipboardSyncing_)
      return;
    clipboardSyncing_ = true;
    const auto revision = clipboardRevision_;
    request("quick-paste-state", {}, [this, revision](auto state) {
      clipboardSyncing_ = false;
      applyClipboardState(state, revision);
    });
  }

  // Background replies belong to the service even if the focused editor changed.
  void backgroundCommand(const QString &command, const QJsonObject &args,
                         std::function<void(QByteArray)> done) {
    auto *watcher = new QDBusPendingCallWatcher(
        bus_.asyncCall("Command", command,
                       QString::fromUtf8(QJsonDocument(args).toJson(QJsonDocument::Compact))), this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this,
            [watcher, done = std::move(done)] {
              QDBusPendingReply<QString> reply = *watcher;
              watcher->deleteLater();
              done(reply.isError() ? QByteArray() : reply.value().toUtf8());
            });
  }

  void activateClipboard() {
    clipboardActivity_.restart();
    if (clipboardTimer_.interval() != 350) clipboardTimer_.start(350);
  }

  void watchSyncEvents(qint64 since = -1) {
    const bool initial = since < 0;
    backgroundCommand(initial ? "sync-event-seq" : "sync-wait-event",
                      initial ? QJsonObject{} : QJsonObject{{"since_seq", since}, {"timeout_ms", 1000}},
                      [this, since](QByteArray data) {
      bool ok = false;
      const auto next = data.toLongLong(&ok);
      if (!ok || next < 0) {
        QTimer::singleShot(1500, this, [this] { watchSyncEvents(); });
        return;
      }
      if (next != since) {
        activateClipboard();
        pollClipboardService(false);
        refreshInbox();
      }
      watchSyncEvents(next);
    });
  }

  void pollClipboardService(bool fullSync) {
    auto &polling = fullSync ? cloudPolling_ : clipboardPolling_;
    if (polling) return;
    polling = true;
    const auto revision = clipboardRevision_;
    backgroundCommand(fullSync ? "poll-services" : "clipboard-poll-fast", {},
                      [this, fullSync, revision, &polling](QByteArray data) {
      polling = false;
      if (!data.isEmpty() && applyClipboardState(QJsonDocument::fromJson(data).object(), revision))
        activateClipboard();
      if (fullSync) refreshInbox();
    });
  }

  void refreshInbox() {
    if (inboxListing_) {
      inboxDirty_ = true;
      return;
    }
    inboxListing_ = true;
    backgroundCommand("relay-list-staged", {}, [this](QByteArray data) {
      inboxListing_ = false;
      if (inboxDirty_) {
        inboxDirty_ = false;
        refreshInbox();
      }
      const auto files = QJsonDocument::fromJson(data).object().value("files");
      if (!files.isArray()) return;
      QSet<QString> ids;
      QJsonObject newest;
      for (const auto &item : files.toArray()) {
        const auto file = item.toObject();
        const auto id = file["transfer_id"].toString();
        if (id.isEmpty()) continue;
        ids.insert(id);
        const auto stamp = file["received_at_ms"].toInteger();
        if (!stagedIds_.contains(id) && (inboxLoaded_ || stamp >= startedAt_) &&
            (newest.isEmpty() || stamp > newest["received_at_ms"].toInteger()))
          newest = file;
      }
      stagedIds_ = std::move(ids);
      inboxLoaded_ = true;
      if (newest.isEmpty()) return;
      const auto sender = newest["sender_device"].toString();
      const auto id = newest["transfer_id"].toString();
      backgroundCommand("relay-devices-mru", {}, [this, sender, id](QByteArray data) {
        if (!stagedIds_.contains(id)) return;
        auto name = sender;
        for (const auto &value : QJsonDocument::fromJson(data).array()) {
          const auto device = value.toObject();
          if (device["device_id"] == sender && !device["device_name"].toString().isEmpty()) {
            name = device["device_name"].toString();
            break;
          }
        }
        name = name.simplified().left(24);
        if (name.isEmpty()) name = "其他设备";
        inboxNotice_->setText(QString("收到来自 %1 的文件（点击打开收件箱）").arg(name.replace("&", "&&")));
        inboxNotice_->show();
        inboxNoticeTimer_.start(10000);
        poll();
      });
    });
  }

  bool systemClipboardMatches(const QString &copyId) const {
    if (copyId.isEmpty() || copyId != pasteCopyId_ || copyId != systemCopyId_)
      return false;
    const bool wayland = waylandClipboard_ && waylandClipboard_->available();
    if (wayland != pasteViaWayland_) return false;
    if (wayland) return observedCopyId_ == copyId;
    const auto *mime = QApplication::clipboard()->mimeData();
    if (!mime) return false;
    if (QString::fromUtf8(mime->data("application/x-vitral-copy-id")) == copyId)
      return true;
    return mime->hasFormat("application/x-vitral-copy-id-" + QString::fromLatin1(copyId.toUtf8().toHex()));
  }

  bool applyClipboardState(const QJsonObject &state, quint64 revision, bool promoted = false,
                           const QString &fileUriPath = {}) {
    if (revision != clipboardRevision_)
      return false;
    const auto copy = state["current_copy"].toObject();
    const auto id = copy["id"].toString();
    const auto text = copy["content"].toString();
    const auto html = copy["kind"].toString() == "html" ? copy["html_content"].toString() : QString();
    const auto stamp = copy["timestamp_ms"].toInteger();
    const bool image = copy["kind"].toString() == "image";
    if (state["skipped"].toBool() || id.isEmpty() || (!promoted && (id == systemCopyId_ || stamp < std::max(localCopyAt_, pendingCopyAt_) ||
        stamp < appliedCopyAt_ ||
        (stamp == appliedCopyAt_ && id.toUtf8() < systemCopyId_.toUtf8()))))
      return false;
    const auto media = copy["media"].toObject();
    auto sha = image ? media["sha256"].toString() : clipboardSha(text.toUtf8());
    const bool local = !promoted && stamp == localCopyAt_ && image == localCopyImage_ &&
                       (image ? sha == localCopySha256_ || localCopyFile_ : text == localCopyText_);
    if (local) {
      // In particular, do not replace Dolphin's file selection with a PNG selection.
      systemCopyId_ = id;
      lastAppliedSha256_ = sha;
      lastAppliedPixelSha256_.clear();
      lastAppliedHtmlSha256_ = html.isEmpty() ? QString() : clipboardSha(html.toUtf8());
      lastAppliedAtMs_ = 0;
      appliedCopyAt_ = stamp;
      const auto device = copy["source_device"].toString();
      if (!device.isEmpty())
        localSourceDevice_ = device;
      if (!image) {
        preferences_.setValue("clipboard/id", id);
        preferences_.setValue("clipboard/text", text);
      }
      return true;
    }
    QByteArray png;
    QImage decoded;
    if (image) {
      const auto blobPath = media["blob_path"].toString();
      if (blobPath.isEmpty() || sha.size() != 64 || sha != sha.toLower())
        return false;
      QFile file(blobPath);
      if (!file.open(QIODevice::ReadOnly) || file.size() > ClipboardByteLimit)
        return false;
      png = file.read(ClipboardByteLimit + 1);
      if (png.isEmpty() || png.size() > ClipboardByteLimit || clipboardSha(png) != sha)
        return false;
      decoded = QImage::fromData(png, "PNG");
      if (decoded.isNull())
        return false;
    }
    const auto pixelSha = image ? clipboardPixelSha(decoded) : QString();
    if (image && pixelSha.isEmpty())
      return false;
    if (waylandClipboard_ && waylandClipboard_->available()) {
      if (!(image ? (fileUriPath.isEmpty() ? waylandClipboard_->setImage(png, id)
                                         : waylandClipboard_->setImageAsFileUri(fileUriPath, png, id))
                  : (html.isEmpty() ? waylandClipboard_->setText(text, id)
                                    : waylandClipboard_->setHtml(text, html, id))))
        return false;
      systemCopyId_ = id;
      pasteCopyId_ = id;
      observedCopyId_.clear(); // Require the compositor to confirm this selection.
      pasteViaWayland_ = true;
      lastAppliedSha256_ = sha;
      lastAppliedPixelSha256_ = pixelSha;
      lastAppliedHtmlSha256_ = html.isEmpty() ? QString() : clipboardSha(html.toUtf8());
      lastAppliedAtMs_ = QDateTime::currentMSecsSinceEpoch();
      lastAppliedLocalCopySerial_ = localCopySerial_;
    } else {
      auto *mime = new QMimeData;
      if (image) {
        mime->setData("image/png", png);
        mime->setImageData(decoded);
        if (!fileUriPath.isEmpty())
          mime->setUrls({QUrl::fromLocalFile(fileUriPath)});
      } else {
        mime->setText(text);
        if (!html.isEmpty()) mime->setHtml(html);
      }
      mime->setData("application/x-vitral-copy-id", id.toUtf8());
      // QClipboard can synchronously emit dataChanged from setMimeData.
      systemCopyId_ = id;
      pasteCopyId_ = id;
      pasteViaWayland_ = false;
      lastAppliedSha256_ = sha;
      lastAppliedPixelSha256_ = pixelSha;
      lastAppliedHtmlSha256_ = html.isEmpty() ? QString() : clipboardSha(html.toUtf8());
      lastAppliedAtMs_ = QDateTime::currentMSecsSinceEpoch();
      lastAppliedLocalCopySerial_ = localCopySerial_;
      QApplication::clipboard()->setMimeData(mime);
    }
    appliedCopyAt_ = stamp;
    if (!image) {
      preferences_.setValue("clipboard/id", id);
      preferences_.setValue("clipboard/text", text);
    }
    const auto source = copy["source_device"].toString();
    if (image && !promoted && !source.isEmpty() && source != localSourceDevice_) {
      clipboardNotice_ = QString("已同步图片 · %1×%2").arg(decoded.width()).arg(decoded.height());
      clipboardNoticeTimer_.start(2500);
      idle_.restart();
      setFaded(false);
      refreshToolbar();
    }
    return true;
  }

  int functionSerial_ = 0;
  void poll() {
    syncClipboard();
    if (polling_)
      return;
    polling_ = true;
    request("panel-state", {}, [this](auto state) {
      polling_ = false;
      if (state.contains("error"))
        return;
      applyTheme(state["theme"].toString("system"));
      sensitive_ = state["sensitive"].toBool();
      for (auto *button : extras_) {
        const auto id = button->objectName();
        if (id == "translate" || id == "polish" || id == "retro" ||
            id == "continuum" || id == "pen" || id == "draw")
          button->setEnabled(!sensitive_);
      }
      if (editor_ != state["editor"].toInt()) {
        editor_ = state["editor"].toInt();
        ++generation_;
        board_->hide();
        clearChoices();
        refreshToolbar();
      }
      bool fullscreen = QApplication::platformName() == "xcb" &&
                        KWindowInfo(KX11Extras::activeWindow(), NET::WMState)
                            .hasState(NET::FullScreen);
      fullscreen |= windows_ && windows_->activeWindow() &&
                    windows_->activeWindow()->isFullscreen();
      const int serial = state["function_serial"].toInt();
      const bool newFunction = serial != functionSerial_ &&
                               state["function_editor"].toInt(-1) == editor_;
      functionSerial_ = serial;
      activeEditor_ = state["active"].toBool();
      if (fullscreen) {
        quickPaste_->hide();
        hide();
        return;
      }
      // A focused Quick Paste surface temporarily deactivates the original editor.
      const bool hasNotice = !clipboardNotice_.isEmpty() || !inboxNotice_->isHidden();
      if (!activeEditor_ && !hasNotice && !quickPaste_->isVisible() && !newFunction) {
        hide();
        return;
      }
      quickPaste_->refresh();
      int tick = state["activity"].toInt();
      if (tick != tick_) {
        tick_ = tick;
        idle_.restart();
      }
      const bool shouldFade = !hasNotice && !underMouse() && !expanded_ &&
                              !board_->isVisible() && !quickPaste_->isVisible() &&
                              idle_.elapsed() >= motion::kDesktopIdleFadeDelayMs;
      setFaded(shouldFade);
      if (newFunction) {
        const int function = state["function"].toInt();
        if (function == 1)
          clipboard();
        else if (function == 2 || function == 3)
          handwriting(function == 3);
      }
      const bool eng = state["english"].toBool();
      lang_->setText(eng ? "En" : "中");
      if (lang_->property("zh").toBool() != !eng) {
        lang_->setProperty("zh", !eng);
        lang_->style()->unpolish(lang_);
        lang_->style()->polish(lang_);
      }
      reposition();
      if (!isVisible())
        show();
    });
  }

  void reposition() {
    adjustSize();
    const QSize sz = size().expandedTo(sizeHint());
    if (sz != size())
      resize(sz);
    const int edgeHideMargin = -sz.width() / 2;
    const int right = faded_ ? edgeHideMargin : 14;
    if (sz == lastSize_ && right == lastRight_)
      return;
    lastSize_ = sz;
    lastRight_ = right;
    if (layer_) {
      layer_->setMargins({0, 0, right, 14});
      layer_->setDesiredSize(sz);
    } else if (auto *scr = screen()) {
      auto r = scr->availableGeometry();
      move(r.right() - sz.width() - right, r.bottom() - sz.height() - 14);
    }
  }

  void closeHandwriting() {
    ++generation_;
    if (continuous_ && board_->isVisible())
      request("set-preedit", {{"text", ""}});
    board_->hide();
    clearChoices();
    refreshToolbar();
  }

  void clipboard() {
    if (quickPaste_->isVisible()) {
      quickPaste_->hide();
      return;
    }
    if (clipboardOpening_)
      return;
    clipboardOpening_ = true;
    const auto generation = ++generation_;
    if (continuous_ && board_->isVisible())
      request("set-preedit", {{"text", ""}});
    board_->hide();
    // Fetch the target identity before showing a surface that takes input focus.
    request("panel-state", {}, [this, generation](auto state) {
      clipboardOpening_ = false;
      if (generation != generation_ || state.contains("error"))
        return;
      quickPaste_->toggle(state["editor"].toInt(-1), state["active"].toBool(),
                          state["ic_id"].toString(), state["field_kind"].toString("general"));
      refreshToolbar();
    });
  }

  void handwriting(bool continuous) {
    if (sensitive_) return;
    ++generation_;
    confirmHwBtn_->setEnabled(true);
    ink_->setEnabled(true);
    if (continuous_ && board_->isVisible())
      request("set-preedit", {{"text", ""}});
    quickPaste_->hide();
    continuous_ = continuous;
    lookupModeBtn_->setChecked(!continuous);
    contModeBtn_->setChecked(continuous);
    confirmHwBtn_->setVisible(continuous);
    hwHintLabel_->setText(continuous ? "点击字位改选备选" : "点击候选字直接上屏");
    ink_->setContinuous(continuous);
    clearChoices();
    board_->show();
    refreshToolbar();
    request("hw-begin",
            {{"mode", continuous ? "ContinuousLattice" : "PhoneticLookup"}});
  }

  void clearChoices() {
    while (auto *item = choices_->takeAt(0)) {
      if (item->widget()) {
        item->widget()->hide();
        item->widget()->deleteLater();
      }
      delete item;
    }
  }

  void commit(const QString &text, bool fromClipboard = false) {
    if (!text.isEmpty())
      request("commit-text",
              {{"text", text}, {"clipboard_commit", fromClipboard}});
  }

  QToolButton *option(QString label, std::function<void()> click) {
    auto *b = new QToolButton(board_);
    b->setObjectName("candBtn");
    b->setText(label);
    b->setAccessibleName(label);
    b->setFocusPolicy(Qt::NoFocus);
    b->setCursor(Qt::PointingHandCursor);
    connect(b, &QToolButton::clicked, this, std::move(click));
    choices_->addWidget(b);
    return b;
  }

  void refineHandwriting(int generation, quint64 ink, qint64 revision = -1) {
    QTimer::singleShot(revision < 0 ? 650 : 160, this, [this, generation, ink, revision] {
      if (generation != generation_ || ink != inkRevision_ || sensitive_ ||
          !board_->isVisible() || !continuous_ || !confirmHwBtn_->isEnabled())
        return;
      request("hw-disambiguate-async", {{"poll", revision >= 0}},
              [this, generation, ink, revision](auto response) {
        if (generation != generation_ || ink != inkRevision_ || sensitive_) return;
        const auto current = response["revision"].toInteger(-1);
        if (current < 0 || (revision >= 0 && current != revision)) return;
        if (response["running"].toBool()) {
          refineHandwriting(generation, ink, current);
          return;
        }
        const auto result = response["result"].toObject();
        if (result.contains("slots") && result != lastHwResult_)
          candidates(result);
      });
    });
  }

  void candidates(QJsonObject r) {
    lastHwResult_ = r;
    clearChoices();
    if (continuous_) {
      request("set-preedit", {{"text", r["composing_text"]}});
      for (const auto &v : r["slots"].toArray()) {
        auto s = v.toObject();
        auto *slot = option(s["char"].toString(), [this, s] {
          ++inkRevision_;
          clearChoices();
          option("←", [this] { candidates(lastHwResult_); });
          int i = 0;
          for (auto c : s["top8"].toArray()) {
            auto text = c.toObject()["char"].toString();
            option(text, [this, s, n = i++] {
              request("hw-override-slot",
                      {{"slot_idx", s["slot_idx"]}, {"candidate_idx", n}},
                      [this, rev = generation_, ink = ++inkRevision_](auto res) {
                        if (rev == generation_ && ink == inkRevision_)
                          candidates(res);
                      });
            });
          }
          reposition();
        });
        if (s["changed_retroactively"].toBool()) {
          slot->setStyleSheet(
              QString("border:1px solid %1;background:%2;")
                  .arg(QString::fromUtf8(colors_->retroactive_fix_glow.css.data()),
                       QString::fromUtf8(colors_->accent_soft.css.data())));
          QTimer::singleShot(handwriting::kRetroactiveHighlightDurationMs, slot,
                             [slot] { slot->setStyleSheet({}); });
        }
      }
    } else {
      int n = 0;
      for (const auto &v : r["candidates"].toArray()) {
        auto c = v.toObject();
        auto ch = c["ch"].toString();
        if (ch.isEmpty())
          ch = c["char"].toString();
        const auto py = c["toned_pinyin"].toString();
        const auto code = c["xiaohe_code"].toString();
        const QString subtitle =
            code.isEmpty() ? py : QString("%1 · %2").arg(py, code);
        option(ch + "\n" + subtitle, [this, ch] {
          commit(ch);
          handwriting(false);
        });
        if (++n == 5)
          break;
      }
    }
    reposition();
  }

  std::unique_ptr<WaylandClipboard> waylandClipboard_;
  QSettings preferences_{"Vitral", "Panel"};
  QPointer<KWayland::Client::PlasmaWindowManagement> windows_;
  QHBoxLayout *tools_ = nullptr;
  QGraphicsOpacityEffect *opacity_ = nullptr;
  QPropertyAnimation *fadeAnim_ = nullptr;
  QList<QToolButton *> pinned_;
  QDBusInterface bus_;
  QToolButton *logo_ = nullptr, *lang_ = nullptr, *edit_ = nullptr,
              *done_ = nullptr;
  QPushButton *lookupModeBtn_ = nullptr, *contModeBtn_ = nullptr,
              *confirmHwBtn_ = nullptr;
  bool editing_ = false;
  QList<QToolButton *> extras_;
  QWidget *board_ = nullptr;
  QuickPastePopup *quickPaste_ = nullptr;
  QLabel *captionLabel_ = nullptr, *hwHintLabel_ = nullptr;
  QJsonObject lastHwResult_;
  quint64 inkRevision_ = 0;
  bool sensitive_ = false;
  const ThemePalette *colors_ = &kDarkTheme;
  bool themeApplied_ = false;
  Ink *ink_ = nullptr;
  QHBoxLayout *choices_ = nullptr;
  LayerShellQt::Window *layer_ = nullptr;
  QTimer timer_, lanClipboardNotification_, clipboardNoticeTimer_;
  QTimer clipboardTimer_, inboxNoticeTimer_;
  QElapsedTimer clipboardActivity_;
  QPushButton *inboxNotice_ = nullptr;
  const qint64 startedAt_ = QDateTime::currentMSecsSinceEpoch();
  QSet<QString> stagedIds_;
  bool inboxLoaded_ = false, inboxListing_ = false, inboxDirty_ = false;
  QString clipboardNotice_;
  QElapsedTimer idle_;
  QSize lastSize_;
  int lastRight_ = INT_MIN;
  int tick_ = -1, generation_ = 0, editor_ = -1;
  bool expanded_ = false, continuous_ = false, polling_ = false, faded_ = false;
  bool activeEditor_ = false;
  bool clipboardOpening_ = false;
};

int main(int argc, char **argv) {
  qputenv("QT_WAYLAND_USE_DATA_CONTROL", "1");
  if (qEnvironmentVariableIsEmpty("QT_WAYLAND_SHELL_INTEGRATION") &&
      (!qEnvironmentVariableIsEmpty("WAYLAND_DISPLAY") ||
       qgetenv("XDG_SESSION_TYPE") == "wayland")) {
    qputenv("QT_WAYLAND_SHELL_INTEGRATION", "layer-shell");
  }
  QApplication app(argc, argv);
  app.setQuitOnLastWindowClosed(false);
  if (!QDBusConnection::sessionBus().registerService("dev.vitral.Panel"))
    return 0;
  Panel panel;
  return app.exec();
}
