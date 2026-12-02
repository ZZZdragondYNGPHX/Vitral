#pragma once

#include "qwayland-ext-data-control-v1.h"
#include <QBuffer>
#include <QDateTime>
#include <QFileInfo>
#include <QGuiApplication>
#include <QImage>
#include <QPainter>
#include <QSocketNotifier>
#include <QStringList>
#include <QTimer>
#include <QUrl>
#include <QWaylandClientExtension>
#include <QtGui/qguiapplication_platform.h>
#include <cerrno>
#include <csignal>
#include <fcntl.h>
#include <functional>
#include <map>
#include <memory>
#include <unistd.h>

inline constexpr qsizetype ClipboardByteLimit = 20 * 1024 * 1024;
inline constexpr qsizetype ClipboardHtmlByteLimit = 2 * 1024 * 1024;

struct ClipboardCapture {
  enum class Kind { Empty, Text, Html, ImageBytes, ImageFile };
  Kind kind = Kind::Empty;
  QString text;
  QString html;
  QByteArray bytes;
  QString mime;
  QString filePath;
  QString sourceUrl;
  QString copyId;
  qint64 timestampMs = 0;
  bool sensitive = false;
};

// File managers retain their file clipboard. Only a single local image is also
// ingested by Vitral; directories, remote URLs and multiple files stay untouched.
inline bool clipboardImageFile(const QList<QUrl> &urls, ClipboardCapture &capture) {
  if (urls.size() != 1 || !urls.front().isLocalFile())
    return false;
  const QFileInfo file(urls.front().toLocalFile());
  static const QStringList extensions{"png", "jpg", "jpeg", "webp", "bmp", "gif"};
  if (!file.isFile() || file.size() <= 0 || file.size() > ClipboardByteLimit ||
      !extensions.contains(file.suffix().toLower()))
    return false;
  capture.kind = ClipboardCapture::Kind::ImageFile;
  capture.filePath = file.absoluteFilePath();
  capture.sourceUrl = urls.front().toString();
  return true;
}

// Qt's built-in clipboard supports wlr-data-control; newer compositors may
// advertise only ext-data-control. Both feed the same clipboard-push service.
class WaylandClipboard final
    : public QWaylandClientExtensionTemplate<WaylandClipboard>,
      public QtWayland::ext_data_control_manager_v1 {
  struct Offer final : QtWayland::ext_data_control_offer_v1 {
    explicit Offer(::ext_data_control_offer_v1 *offer)
        : QtWayland::ext_data_control_offer_v1(offer) {}
    ~Offer() override { destroy(); }
    QStringList mimes;
    QString copyId;
    bool sensitive = false;
    QString textMime() const {
      for (const auto &mime : {"text/plain;charset=utf-8", "text/plain"})
        if (mimes.contains(mime)) return mime;
      return {};
    }
    QString preferredMime() const {
      for (const auto &mime : {"image/png", "image/webp", "image/jpeg", "image/bmp",
                               "text/uri-list"})
        if (mimes.contains(mime)) return mime;
      return textMime();
    }
    void ext_data_control_offer_v1_offer(const QString &type) override {
      mimes.append(type);
      if (type.startsWith("application/x-vitral-copy-id-"))
        copyId = QString::fromUtf8(QByteArray::fromHex(type.mid(QString("application/x-vitral-copy-id-").size()).toLatin1()));
      sensitive |= type == "x-kde-passwordManagerHint";
    }
  };
  struct Transfer final : QObject {
    int fd;
    QByteArray data;
    qsizetype offset = 0;
    QSocketNotifier notifier;
    QTimer timeout;
    Transfer(int fd, QByteArray data, QObject *parent)
        : QObject(parent), fd(fd), data(std::move(data)), notifier(fd, QSocketNotifier::Write, this) {
      const auto flags = fcntl(fd, F_GETFL);
      if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0) {
        finish();
        return;
      }
      timeout.setSingleShot(true);
      connect(&timeout, &QTimer::timeout, this, [this] { finish(); });
      timeout.start(2000);
      connect(&notifier, &QSocketNotifier::activated, this, [this] {
        const auto n = write(this->fd, this->data.constData() + offset,
                             this->data.size() - offset);
        if (n > 0) offset += n;
        if (offset == this->data.size() ||
            (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR))
          finish();
      });
    }
    void finish() {
      notifier.setEnabled(false);
      timeout.stop();
      if (fd >= 0) close(fd);
      fd = -1;
      deleteLater();
    }
    ~Transfer() override { if (fd >= 0) close(fd); }
  };
  struct Source final : QObject, QtWayland::ext_data_control_source_v1 {
    QByteArray data, id, uri, html;
    bool image;
    Source(::ext_data_control_source_v1 *source, const QByteArray &data,
           const QString &id, bool image, const QString &filePath, QObject *parent,
           const QString &htmlText = {})
        : QObject(parent), QtWayland::ext_data_control_source_v1(source),
          data(data), id(id.toUtf8()), html(htmlText.toUtf8()), image(image) {
      if (image) {
        offer("image/png");
        if (filePath.isEmpty()) {
          offer("image/bmp");
        } else {
          uri = QUrl::fromLocalFile(filePath).toEncoded() + "\r\n";
          offer("text/uri-list");
        }
      } else {
        if (!html.isEmpty()) offer("text/html");
        offer("text/plain;charset=utf-8");
        offer("text/plain");
      }
      offer("application/x-vitral-copy-id-" + QString::fromLatin1(this->id.toHex()));
    }
    ~Source() override { destroy(); }
    void ext_data_control_source_v1_send(const QString &mime, int32_t fd) override {
      QByteArray payload;
      if ((image && mime == "image/png") || (!image && mime.startsWith("text/plain"))) {
        payload = data; // QByteArray shares the PNG storage across concurrent readers.
      } else if (!image && mime == "text/html" && !html.isEmpty()) {
        payload = html;
      } else if (image && mime == "image/bmp") {
        const auto decoded = QImage::fromData(data, "PNG");
        if (decoded.isNull()) { close(fd); return; }
        QImage opaque(decoded.size(), QImage::Format_RGB888);
        if (opaque.isNull()) { close(fd); return; }
        opaque.fill(Qt::white);
        QPainter painter(&opaque);
        painter.drawImage(0, 0, decoded);
        painter.end();
        QBuffer buffer(&payload);
        if (!buffer.open(QIODevice::WriteOnly) || !opaque.save(&buffer, "BMP")) {
          close(fd);
          return;
        }
      } else if (mime == "text/uri-list" && !uri.isEmpty()) {
        payload = uri;
      } else if (mime == "application/x-vitral-copy-id-" + QString::fromLatin1(id.toHex())) {
        payload = id;
      } else {
        close(fd);
        return;
      }
      // Transfers outlive a cancelled Source so an already requested paste can finish.
      new Transfer(fd, std::move(payload), parent());
    }
    void ext_data_control_source_v1_cancelled() override { deleteLater(); }
  };
  struct Device final : QtWayland::ext_data_control_device_v1 {
    WaylandClipboard &owner;
    bool finished = false;
    std::map<::ext_data_control_offer_v1 *, std::unique_ptr<Offer>> offers;
    Device(WaylandClipboard &owner, ::ext_data_control_device_v1 *device)
        : QtWayland::ext_data_control_device_v1(device), owner(owner) {}
    ~Device() override { destroy(); }
    void ext_data_control_device_v1_data_offer(
        ::ext_data_control_offer_v1 *offer) override {
      offers.emplace(offer, std::make_unique<Offer>(offer));
    }
    void ext_data_control_device_v1_selection(
        ::ext_data_control_offer_v1 *offer) override {
      owner.cancelRead();
      auto selected = offers.find(offer);
      const auto stamp = QDateTime::currentMSecsSinceEpoch();
      if (selected != offers.end()) {
        owner.pendingOffer_ = std::move(selected->second);
        offers.erase(selected);
        ClipboardCapture capture;
        capture.copyId = owner.pendingOffer_->copyId;
        capture.sensitive = owner.pendingOffer_->sensitive;
        capture.timestampMs = stamp;
        // Invalidate pending cloud reads before asynchronously consuming a new selection.
        owner.copied_(capture);
        const auto mime = owner.pendingOffer_->preferredMime();
        if (!mime.isEmpty()) owner.receive(mime, stamp);
        else owner.cancelRead();
      } else {
        ClipboardCapture capture;
        capture.timestampMs = offer ? stamp : 0;
        owner.copied_(capture);
      }
    }
    void ext_data_control_device_v1_primary_selection(
        ::ext_data_control_offer_v1 *offer) override {
      offers.erase(offer);
    }
    void ext_data_control_device_v1_finished() override {
      finished = true;
      owner.cancelRead();
    }
  };

public:
  explicit WaylandClipboard(std::function<void(ClipboardCapture)> copied)
      : QWaylandClientExtensionTemplate(1), copied_(std::move(copied)) {
    readTimeout_.setSingleShot(true);
    connect(&readTimeout_, &QTimer::timeout, this, [this] { failRead(); });
    connect(this, &QWaylandClientExtension::activeChanged, this, [this] {
      cancelRead();
      auto *native = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
      if (isActive() && native && native->seat())
        device_ = std::make_unique<Device>(*this, get_data_device(native->seat()));
      else
        device_.reset();
    });
    std::signal(SIGPIPE, SIG_IGN);
    initialize();
  }
  bool available() const { return isActive() && device_ && !device_->finished; }
  bool setText(const QString &text, const QString &id) {
    return setSource(text.toUtf8(), id, false, {});
  }
  bool setHtml(const QString &plainText, const QString &html, const QString &id) {
    return !plainText.isEmpty() && !html.isEmpty() &&
           html.toUtf8().size() <= ClipboardHtmlByteLimit &&
           setSource(plainText.toUtf8(), id, false, {}, html);
  }
  bool setImage(const QByteArray &pngBytes, const QString &id) {
    return !pngBytes.isEmpty() && pngBytes.size() <= ClipboardByteLimit &&
           setSource(pngBytes, id, true, {});
  }
  bool setImageAsFileUri(const QString &filePath, const QByteArray &pngBytes, const QString &id) {
    return !filePath.isEmpty() && !pngBytes.isEmpty() && pngBytes.size() <= ClipboardByteLimit &&
           setSource(pngBytes, id, true, filePath);
  }
  ~WaylandClipboard() override {
    cancelRead();
    device_.reset();
    if (isActive()) destroy();
  }

private:
  bool setSource(const QByteArray &data, const QString &id, bool image, const QString &filePath,
                 const QString &html = {}) {
    if (!available()) return false;
    auto *source = new Source(create_data_source(), data, id, image, filePath, this, html);
    device_->set_selection(source->object());
    return true;
  }
  void stopRead() {
    readTimeout_.stop();
    if (notifier_) {
      notifier_->setEnabled(false);
      disconnect(notifier_.get(), nullptr, this, nullptr);
      notifier_.release()->deleteLater();
    }
    if (fd_ >= 0) close(fd_);
    fd_ = -1;
    bytes_.clear();
  }
  void cancelRead() {
    stopRead();
    pendingOffer_.reset();
    pendingText_ = {};
    readingHtml_ = false;
  }
  void failRead() {
    auto text = std::move(pendingText_);
    const bool keepText = readingHtml_;
    cancelRead();
    if (keepText) copied_(std::move(text));
  }
  void receive(const QString &mime, qint64 copiedAt) {
    stopRead();
    readingHtml_ = mime == "text/html";
    int pipefd[2];
    if (pipe2(pipefd, O_CLOEXEC) != 0) { failRead(); return; }
    fd_ = pipefd[0];
    const auto flags = fcntl(fd_, F_GETFL);
    if (flags < 0 || fcntl(fd_, F_SETFL, flags | O_NONBLOCK) < 0) {
      close(pipefd[1]);
      failRead();
      return;
    }
    pendingOffer_->receive(mime, pipefd[1]);
    close(pipefd[1]);
    readTimeout_.start(2000);
    notifier_ = std::make_unique<QSocketNotifier>(fd_, QSocketNotifier::Read, this);
    connect(notifier_.get(), &QSocketNotifier::activated, this, [this, mime, copiedAt] {
      char chunk[8192];
      for (;;) {
        const auto count = read(fd_, chunk, sizeof(chunk));
        if (count > 0) {
          const auto limit = readingHtml_ ? ClipboardHtmlByteLimit : ClipboardByteLimit;
          if (bytes_.size() + count > limit) { failRead(); return; }
          bytes_.append(chunk, count);
        } else if (count == 0) {
          ClipboardCapture capture;
          capture.copyId = pendingOffer_->copyId;
          capture.sensitive = pendingOffer_->sensitive;
          capture.timestampMs = copiedAt;
          capture.mime = mime;
          if (readingHtml_) {
            capture = std::move(pendingText_);
            if (!bytes_.isEmpty()) {
              capture.kind = ClipboardCapture::Kind::Html;
              capture.html = QString::fromUtf8(bytes_);
              capture.mime = "text/html";
            }
          } else if (mime.startsWith("image/")) {
            capture.kind = ClipboardCapture::Kind::ImageBytes;
            capture.bytes = std::move(bytes_);
          } else if (mime == "text/uri-list") {
            QList<QUrl> urls;
            for (const auto &line : QString::fromUtf8(bytes_).split('\n')) {
              const auto trimmed = line.trimmed();
              if (!trimmed.isEmpty() && !trimmed.startsWith('#'))
                urls.append(QUrl(trimmed, QUrl::StrictMode));
            }
            if (!clipboardImageFile(urls, capture)) {
              const auto fallback = pendingOffer_->textMime();
              if (!fallback.isEmpty()) { receive(fallback, copiedAt); return; }
            }
          } else {
            capture.kind = ClipboardCapture::Kind::Text;
            capture.text = QString::fromUtf8(bytes_);
            if (!capture.text.isEmpty() && pendingOffer_->mimes.contains("text/html")) {
              pendingText_ = std::move(capture);
              receive("text/html", copiedAt);
              return;
            }
          }
          cancelRead();
          copied_(std::move(capture));
          return;
        } else if (errno == EINTR) {
          continue;
        } else {
          if (errno != EAGAIN && errno != EWOULDBLOCK) failRead();
          return;
        }
      }
    });
  }
  std::function<void(ClipboardCapture)> copied_;
  std::unique_ptr<Device> device_;
  std::unique_ptr<Offer> pendingOffer_;
  std::unique_ptr<QSocketNotifier> notifier_;
  QTimer readTimeout_;
  int fd_ = -1;
  QByteArray bytes_;
  ClipboardCapture pendingText_;
  bool readingHtml_ = false;
};
