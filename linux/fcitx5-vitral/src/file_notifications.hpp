#pragma once
#include <QProcess>
#include <QSet>
#include <QSocketNotifier>
#include <poll.h>
#include <systemd/sd-bus.h>

// Let Qt drive sd-bus authentication, replies and notification actions.
// No synchronous round-trip to the notification daemon on the panel thread.
class FileNotifications : public QObject {
public:
  ~FileNotifications() override { sd_bus_close_unref(bus_); }

  void show(const QString &body) {
    if (!bus_ && !connectBus()) return;
    const auto text = body.toHtmlEscaped().toUtf8();
    const int rc = sd_bus_call_method_async(
        bus_, nullptr, service, path, service, "Notify", notified, this,
        "susssasa{sv}i", "Vitral", 0u, "vitral", "文件盒收到新文件", text.constData(),
        2, "default", "打开文件盒", 0, -1);
    if (rc < 0) qWarning("Vitral Notify: %d", rc);
    process();
  }

private:
  static constexpr auto service = "org.freedesktop.Notifications";
  static constexpr auto path = "/org/freedesktop/Notifications";
  sd_bus *bus_ = nullptr;
  QSocketNotifier *read_ = nullptr, *write_ = nullptr;
  QSet<uint32_t> active_;

  static int notified(sd_bus_message *msg, void *ctx, sd_bus_error *) {
    uint32_t id;
    if (sd_bus_message_read(msg, "u", &id) > 0)
      static_cast<FileNotifications *>(ctx)->active_.insert(id);
    return 0;
  }
  static int signalReceived(sd_bus_message *msg, void *ctx, sd_bus_error *) {
    auto &active = static_cast<FileNotifications *>(ctx)->active_;
    uint32_t id;
    if (sd_bus_message_read(msg, "u", &id) <= 0 || !active.remove(id)) return 0;
    const char *action = nullptr;
    if (sd_bus_message_is_signal(msg, service, "ActionInvoked") &&
        sd_bus_message_read(msg, "s", &action) > 0 && QByteArrayView(action) == "default")
      QProcess::startDetached("vitral-desktop", {"--filebox"});
    return 0;
  }
  bool connectBus() {
    if (sd_bus_open_user(&bus_) < 0) return false;
    for (auto *name : {"ActionInvoked", "NotificationClosed"})
      sd_bus_match_signal_async(bus_, nullptr, service, path, service, name,
                                signalReceived, nullptr, this);
    const int fd = sd_bus_get_fd(bus_);
    read_ = new QSocketNotifier(fd, QSocketNotifier::Read, this);
    write_ = new QSocketNotifier(fd, QSocketNotifier::Write, this);
    for (auto *watcher : {read_, write_})
      connect(watcher, &QSocketNotifier::activated, this, &FileNotifications::process);
    return true;
  }
  void process() {
    int rc;
    do { rc = sd_bus_process(bus_, nullptr); } while (rc > 0);
    const int events = rc < 0 ? rc : sd_bus_get_events(bus_);
    if (events < 0) {
      for (auto *watcher : {read_, write_}) {
        watcher->setEnabled(false);
        watcher->deleteLater();
      }
      active_.clear();
      bus_ = sd_bus_close_unref(bus_);
      return;
    }
    read_->setEnabled(events & POLLIN);
    write_->setEnabled(events & POLLOUT);
  }
};
