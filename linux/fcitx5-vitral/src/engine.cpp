#include "control.hpp"
#include "editor.hpp"
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QProcess>
#include <QProcessEnvironment>
#include <QSettings>
#include <QStandardPaths>
#include <QStringList>
#include <QSysInfo>
#include <QUuid>
#include <QTemporaryFile>
#include <atomic>
#include <csignal>
#include <fcitx-config/configuration.h>
#include <fcitx-config/rawconfig.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/eventdispatcher.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/action.h>
#include <fcitx/statusarea.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <functional>
#include <mutex>
#include <set>
#include <stdexcept>

#include "vitral_core.h"
#include "vitral_tokens.hpp"

namespace {
using namespace fcitx;
using namespace vitral::tokens;

constexpr bool canReportIdleDeletion(CapabilityFlags capabilities) {
  constexpr auto passwordOrSensitive =
      static_cast<CapabilityFlags::storage_type>(CapabilityFlag::PasswordOrSensitive);
  return (capabilities.toInteger() & passwordOrSensitive) == 0;
}

static_assert(canReportIdleDeletion(CapabilityFlag::NoFlag));
static_assert(!canReportIdleDeletion(CapabilityFlag::Password));
static_assert(!canReportIdleDeletion(CapabilityFlag::Sensitive));

struct CandidateNavigation {
  bool handled;
  int selected;
  KeySym page;
  bool selectLast;
};

constexpr CandidateNavigation navigateCandidate(KeySym key, int count, int selected,
                                                bool hasPrev, bool hasNext,
                                                bool composing, bool shift) {
  if (shift)
    return {false, selected, FcitxKey_None, false};
  if (count == 0)
    return {composing && (key == FcitxKey_Left || key == FcitxKey_Right),
            selected, FcitxKey_None, false};
  selected = std::clamp(selected, 0, count - 1);
  if (key == FcitxKey_Left && selected > 0)
    return {true, selected - 1, FcitxKey_None, false};
  if (key == FcitxKey_Right && selected + 1 < count)
    return {true, selected + 1, FcitxKey_None, false};
  if ((key == FcitxKey_Left || key == FcitxKey_Up) && hasPrev)
    return {true, 0, FcitxKey_Page_Up, key == FcitxKey_Left};
  if ((key == FcitxKey_Right || key == FcitxKey_Down) && hasNext)
    return {true, 0, FcitxKey_Page_Down, false};
  return {key == FcitxKey_Left || key == FcitxKey_Right ||
              key == FcitxKey_Up || key == FcitxKey_Down,
          selected, FcitxKey_None, false};
}

// Exercise short last pages, boundaries, composing/idle state and modifiers.
static_assert([] {
  for (bool composing : {false, true}) {
    for (int count = 1; count <= 5; ++count) {
      for (int selected = 0; selected < count; ++selected) {
        auto left = navigateCandidate(FcitxKey_Left, count, selected, false, false, composing, false);
        auto right = navigateCandidate(FcitxKey_Right, count, selected, false, false, composing, false);
        if (!left.handled || left.page || left.selected != std::max(0, selected - 1) ||
            !right.handled || right.page || right.selected != std::min(count - 1, selected + 1))
          return false;
        for (auto key : {FcitxKey_Up, FcitxKey_Down}) {
          auto page = navigateCandidate(key, count, selected, true, true, composing, false);
          auto edge = navigateCandidate(key, count, selected, false, false, composing, false);
          if (!page.handled || page.selected != 0 || page.selectLast ||
              page.page != (key == FcitxKey_Up ? FcitxKey_Page_Up : FcitxKey_Page_Down) ||
              !edge.handled || edge.page || edge.selected != selected)
            return false;
        }
      }
      auto prev = navigateCandidate(FcitxKey_Left, count, 0, true, true, composing, false);
      auto next = navigateCandidate(FcitxKey_Right, count, count - 1, true, true, composing, false);
      if (prev.page != FcitxKey_Page_Up || !prev.selectLast ||
          next.page != FcitxKey_Page_Down || next.selectLast)
        return false;
    }
  }
  for (auto key : {FcitxKey_Left, FcitxKey_Right, FcitxKey_Up, FcitxKey_Down}) {
    if (navigateCandidate(key, 5, 2, true, true, true, true).handled ||
        navigateCandidate(key, 0, 0, false, false, false, false).handled)
      return false;
  }
  return navigateCandidate(FcitxKey_Left, 0, 0, false, false, true, false).handled &&
         navigateCandidate(FcitxKey_Right, 0, 0, false, false, true, false).handled;
}());

QJsonObject unpack(VitralStringResult result) {
  QJsonObject data;
  if (result.status == VITRAL_STATUS_OK && result.json_utf8) {
    data = QJsonDocument::fromJson(result.json_utf8).object();
  } else {
    FCITX_ERROR() << "Vitral: "
                  << (result.error_message ? result.error_message
                                           : "core operation failed");
  }
  vitral_free_result(result);
  return data;
}

class Choice final : public CandidateWord {
public:
  using Select = std::function<void(InputContext *)>;
  Choice(const QString &text, const QString &label, Select select)
      : CandidateWord(Text(text.toStdString())), select_(std::move(select)) {
    setCustomLabel(Text(label.toStdString()));
  }
  Choice(const QJsonObject &candidate, Select select)
      : CandidateWord(Text(candidate["text"].toString().toStdString())),
        select_(std::move(select)) {
    const auto comment = candidate["comment"].toString();
    if (!comment.isEmpty()) {
      const bool suggestion = candidate["kind"] == "idiom_suggestion";
      setComment(Text(comment.toStdString(), suggestion ? TextFormatFlag::Bold
                                                       : TextFormatFlag::NoFlag));
    }
    setCustomLabel(Text(std::to_string(candidate["index"].toInt() + 1) + " "));
  }
  void select(InputContext *ic) const override {
    auto callback = select_;
    callback(ic);
  }

private:
  Select select_;
};

class PagedCandidateList final : public CommonCandidateList {
public:
  using Page = std::function<void(KeySym)>;
  PagedCandidateList(bool hasPrev, bool hasNext, Page page)
      : hasPrev_(hasPrev), hasNext_(hasNext), page_(std::move(page)) {}
  bool hasPrev() const override { return hasPrev_; }
  bool hasNext() const override { return hasNext_; }
  bool usedNextBefore() const override { return hasPrev_; }
  void prev() override {
    if (hasPrev_) {
      auto callback = page_;
      callback(FcitxKey_Page_Up);
    }
  }
  void next() override {
    if (hasNext_) {
      auto callback = page_;
      callback(FcitxKey_Page_Down);
    }
  }

private:
  bool hasPrev_, hasNext_;
  Page page_;
};

class Engine final : public InputMethodEngineV2 {
public:
  explicit Engine(Instance *instance) : instance_(instance) {
    dispatcher_.attach(&instance_->eventLoop());
    fileboxAction_.setShortText("文件盒 / 随手传");
    fileboxAction_.setIcon("vitral");
    fileboxAction_.registerAction("vitral-filebox", &instance_->userInterfaceManager());
    fileboxAction_.connect<SimpleAction::Activated>([](InputContext *) {
      auto environment = QProcessEnvironment::systemEnvironment();
      environment.remove("WAYLAND_SOCKET");
      QProcess desktop;
      desktop.setProgram("vitral-desktop");
      desktop.setArguments({"--filebox"});
      desktop.setProcessEnvironment(environment);
      desktop.startDetached();
    });
    auto configDir =
        QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation);
    QFile file(configDir + "/vitral/settings.json");
    QJsonObject cfg;
    if (file.open(QIODevice::ReadOnly))
      cfg = QJsonDocument::fromJson(file.readAll()).object();
    for (auto it = cfg.begin(); it != cfg.end();) {
      if (it.value().isNull())
        it = cfg.erase(it);
      else
        ++it;
    }
    if (cfg.value("known_devices").isArray()) {
      QJsonArray cleanedDevices;
      for (const auto &entry : cfg.value("known_devices").toArray()) {
        if (!entry.isObject()) {
          cleanedDevices.append(entry);
          continue;
        }
        auto dev = entry.toObject();
        for (auto it = dev.begin(); it != dev.end();) {
          if (it.value().isNull())
            it = dev.erase(it);
          else
            ++it;
        }
        cleanedDevices.append(dev);
      }
      cfg.insert("known_devices", cleanedDevices);
    }
    if (!cfg.contains("frecency_half_life_sec"))
      cfg.insert("frecency_half_life_sec", 604800);
    readPredictionSettings(cfg);
    setPanelTheme(cfg);
    const auto data =
        QStandardPaths::writableLocation(QStandardPaths::GenericDataLocation) +
        "/vitral";
    QSettings identity("Vitral", "Installation");
    if (!identity.contains("id"))
      identity.setValue("id",
                        QUuid::createUuid().toString(QUuid::WithoutBraces));
    cfg.insert("device_id", identity.value("id").toString());
    cfg.insert("device_name", QSysInfo::machineHostName());
    cfg.insert("data_dir", data);
    cfg.insert("background_sync", true);
    const auto assets = QStandardPaths::locate(
        QStandardPaths::GenericDataLocation, "vitral/assets",
        QStandardPaths::LocateDirectory);
    if (!cfg.contains("assets_dir") && !assets.isEmpty())
      cfg.insert("assets_dir", assets);
    const auto encoded = QJsonDocument(cfg).toJson(QJsonDocument::Compact);
    char *error = nullptr;
    if (vitral_init(encoded.constData(), &core_, &error) != VITRAL_STATUS_OK) {
      std::string why = error ? error : "Vitral initialization failed";
      vitral_free_string(error);
      throw std::runtime_error(why);
    }
    shortcuts_ = command("shortcuts-state")["bindings"].toArray();
    control_ = std::make_unique<DesktopControl>(
        core_,
        [this](std::string cmd, std::string args) {
          auto payload =
              QJsonDocument::fromJson(QByteArray::fromStdString(args)).object();
          if (cmd == "configure") {
            dispatcher_.schedule([this, payload] { applyAppearance(payload); });
            return;
          }
          auto epoch = payload["editor"].toInt(-1);
          auto text = payload["text"].toString();
          const bool clipboardCommit = payload["clipboard_commit"].toBool(false);
          dispatcher_.schedule([this, epoch, clipboardCommit,
                                cmd = std::move(cmd), text = std::move(text)] {
            auto *ic = instance_->lastFocusedInputContext();
            if (epoch < 0 || epoch != editor_ || !ic || !ic->hasFocus() ||
                instance_->inputMethod(ic) != "vitral")
              return;
            if (!current(ic) || sensitive(ic))
              return;
            cancelPrediction(ic);
            stopAssist(ic);
            if (cmd == "retroactive-fix") {
              startRetro(ic);
              return;
            }
            if (cmd == "continuum-assist") {
              chooseDevice(ic);
              return;
            }
            if (cmd == "forward-paste") {
              ic->forwardKey(fcitx::Key(FcitxKey_v, fcitx::KeyState::Ctrl));
              return;
            }
            if (cmd == "translate-selection" || cmd == "polish-selection") {
              inlineAi(ic, cmd == "translate-selection");
              return;
            }
            if (cmd == "toggle-language") {
              auto action = unpack(vitral_process_key(core_, 0, 1u << 30,
                                                      VITRAL_SWIPE_DIR_NONE));
              english_ = action["lang_mode"].toString() == "en";
              render(ic, action);
              ic->updateUserInterface(UserInterfaceComponent::StatusArea);
              return;
            }
            if (cmd == "commit-text") {
              if (composing_)
                unpack(vitral_process_key(core_, FcitxKey_Escape, 0,
                                         VITRAL_SWIPE_DIR_NONE));
              command("reset-commit-context", {});
              lastCommitCursor_ = -1;
              lastCommitBefore_.clear();
              lastCommitAfter_.clear();
              composing_ = false;
              hasPrev_ = hasNext_ = false;
              clearPanel(ic);
              handwriting_ = false;
              commitText(ic, text);
              if (!clipboardCommit) scheduleAutomaticPrediction();
            } else {
              handwriting_ = !text.isEmpty();
              Text ink(text.toStdString(), TextFormatFlag::Underline);
              if (ic->capabilityFlags().test(CapabilityFlag::Preedit))
                ic->inputPanel().setClientPreedit(ink);
              else
                ic->inputPanel().setPreedit(ink);
            }
            ic->updatePreedit();
            ic->updateUserInterface(UserInterfaceComponent::InputPanel);
          });
        },
        [this] {
          std::lock_guard lock(activeIcMutex_);
          return QJsonDocument(
                     QJsonObject{
                         {"active", active_.load()},
                         {"sensitive", lastFocusSensitive_.load()},
                         {"field_kind", field_},
                         {"ic_id", active_.load() ? activeIcId_ : QString()},
                         {"editor", editor_.load()},
                         {"english", english_.load()},
                         {"theme", panelTheme_.load() == 1   ? "light"
                                   : panelTheme_.load() == 2 ? "dark"
                                                             : "system"},
                         {"activity", activity_.load()},
                         {"function", function_.load()},
                         {"function_serial", functionSerial_.load()},
                         {"function_editor", functionEditor_.load()}})
              .toJson(QJsonDocument::Compact)
              .toStdString();
        });
    capabilityWatch_ = instance_->watchEvent(
        EventType::InputContextCapabilityChanged, EventWatcherPhase::Default,
        [this](Event &event) {
          auto &icEvent = static_cast<InputContextEvent &>(event);
          auto *ic = icEvent.inputContext();
          if (active_.load() && ic && ic == instance_->lastFocusedInputContext() &&
              instance_->inputMethod(ic) == "vitral") {
            if (fieldKind(ic) != field_ || sensitive(ic) != lastFocusSensitive_)
              syncFocusState(ic);
          }
        });
    surroundingWatch_ = instance_->watchEvent(
        EventType::InputContextSurroundingTextUpdated, EventWatcherPhase::Default,
        [this](Event &event) {
          auto *ic = static_cast<InputContextEvent &>(event).inputContext();
          if (!current(ic))
            return;
          if (sensitive(ic) != lastFocusSensitive_ || fieldKind(ic) != field_) {
            syncFocusState(ic);
            return;
          }
          if (predictionId_ && !predictionMatches(ic))
            cancelPrediction(ic);
          if (assist_ != Assist::None && !assistMatches(ic))
            stopAssist(ic, true);
        });
    startPanel();
  }

  void startPanel() {
    if (panelPid_ > 0 && ::kill(static_cast<pid_t>(panelPid_), 0) == 0)
      return;
    panelPid_ = 0;
    auto bin = QStandardPaths::findExecutable("vitral-panel");
    if (bin.isEmpty())
      return;
    auto environment = QProcessEnvironment::systemEnvironment();
    // KWin's private input-method socket belongs to Fcitx, not the panel.
    environment.remove("WAYLAND_SOCKET");
    QProcess proc;
    proc.setProgram(bin);
    proc.setProcessEnvironment(environment);
    qint64 pid = 0;
    if (proc.startDetached(&pid))
      panelPid_ = pid;
  }

  ~Engine() override {
    if (panelPid_ > 0)
      ::kill(static_cast<pid_t>(panelPid_), SIGTERM);
    capabilityWatch_.reset();
    surroundingWatch_.reset();
    stopAssist(nullptr);
    cancelPrediction(nullptr);
    control_.reset();
    vitral_shutdown(core_);
  }

  static bool sensitive(InputContext *ic) {
    return !ic || ic->capabilityFlags().testAny(CapabilityFlag::PasswordOrSensitive);
  }

  bool current(InputContext *ic) const {
    return active_ && ic && ic->hasFocus() && ic == instance_->lastFocusedInputContext() &&
           instance_->inputMethod(ic) == "vitral" && editorId(ic) == activeIcId_;
  }

  static QString editorId(InputContext *ic) {
    const auto &uuid = ic->uuid();
    return QString::fromLatin1(
        QByteArray(reinterpret_cast<const char *>(uuid.data()), uuid.size()).toHex());
  }

  static QString fieldKind(InputContext *ic) {
    if (sensitive(ic)) return "password";
    const auto flags = ic->capabilityFlags();
    if (flags.test(CapabilityFlag::Email)) return "email";
    if (flags.test(CapabilityFlag::Url)) return "url";
    if (flags.test(CapabilityFlag::Dialable)) return "phone";
    if (flags.testAny(CapabilityFlags{CapabilityFlag::Number, CapabilityFlag::Digit})) return "number";
    if (flags.test(CapabilityFlag::Terminal)) return "code";
    return "general";
  }

  // The only read of the client buffer. Gate even the validity/selection probes.
  static const SurroundingText *surrounding(InputContext *ic) {
    if (!ic || !ic->hasFocus() || !vitral::editor::canRead(ic->capabilityFlags()))
      return nullptr;
    const auto &text = ic->surroundingText();
    return text.isValid() ? &text : nullptr;
  }

  QJsonObject binding() const {
    return {{"editor_id", activeIcId_}, {"editor_epoch", editor_.load()}};
  }

  void updateContext(InputContext *ic) {
    const bool restricted = ic ? sensitive(ic) : lastFocusSensitive_.load();
    auto args = binding();
    args.insert("app_id", appId_);
    args.insert("field_kind", field_);
    args.insert("is_password", restricted);
    args.insert("no_personalized_learning", restricted);
    args.insert("allow_remote_ai", ic && !restricted);
    args.insert("context_before", contextBefore(ic));
    args.insert("context_after", contextAfter(ic));
    command("editor-context", args);
  }

  void syncFocusState(InputContext *ic) {
    cancelPrediction(ic);
    stopAssist(ic);
    {
      std::lock_guard lock(activeIcMutex_);
      ++editor_;
      activeIcId_ = ic ? editorId(ic) : QString();
      active_ = ic != nullptr;
      if (ic) {
        lastFocusSensitive_ = sensitive(ic);
        field_ = fieldKind(ic);
      }
    }
    composing_ = handwriting_ = hasPrev_ = hasNext_ = shiftHeld_ = false;
    shortcutKeysDown_.clear();
    lastCommitCursor_ = -1;
    lastCommitBefore_.clear();
    lastCommitAfter_.clear();
    ++view_;
    if (ic) {
      appId_ = ic->program().empty() ? "desktop" : QString::fromStdString(ic->program());
      clearPanel(ic);
    }
    updateContext(ic);
  }

  void activate(const InputMethodEntry &, InputContextEvent &event) override {
    auto *ic = event.inputContext();
    ic->statusArea().addAction(StatusGroup::InputMethod, &fileboxAction_);
    syncFocusState(ic);
    ++activity_;
    startPanel();
    unpack(vitral_on_ime_open(core_));
    render(ic, command("candidate-state"));
    if (predictionEnabled_ && predictionAuto_ && !lastFocusSensitive_.load())
      schedulePrediction("catch_up", 1);
  }

  void reset(const InputMethodEntry &, InputContextEvent &event) override {
    if (current(event.inputContext()))
      syncFocusState(event.inputContext());
  }

  void deactivate(const InputMethodEntry &, InputContextEvent &event) override {
    syncFocusState(nullptr);
    clearPanel(event.inputContext());
    unpack(vitral_on_ime_close(core_));
  }

  void keyEvent(const InputMethodEntry &, KeyEvent &event) override {
    auto key = event.key();
    auto sym = key.sym();
    auto *ic = event.inputContext();
    if (!current(ic))
      return;
    if (sensitive(ic) != lastFocusSensitive_ || fieldKind(ic) != field_ ||
        (!ic->program().empty() && appId_ != QString::fromStdString(ic->program())))
      syncFocusState(ic);
    if (sensitive(ic))
      return;
    if (!event.isRelease() && !key.isModifier()) {
      shiftHeld_ = false;
      if (shortcutKeysDown_.contains(sym) || handlePrediction(ic, key) ||
          handleAssist(ic, key)) {
        shortcutKeysDown_.insert(sym);
        event.filterAndAccept();
        return;
      }
      cancelPrediction(ic);
    }
    if (sym == FcitxKey_Shift_L || sym == FcitxKey_Shift_R) {
      if (key.states().test(KeyState::Ctrl) ||
          key.states().test(KeyState::Alt) ||
          key.states().test(KeyState::Super)) {
        shiftHeld_ = false;
        return;
      }
      if (event.isRelease() && shiftHeld_ && assist_ == Assist::None &&
          runShortcut(ic, "Shift"))
        event.filterAndAccept();
      shiftHeld_ = !event.isRelease();
      return;
    }
    shiftHeld_ = false;
    ++activity_;
    if (event.isRelease()) {
      if (shortcutKeysDown_.erase(sym))
        event.filterAndAccept();
      return;
    }
    QString shortcut;
    if (sym >= FcitxKey_F1 && sym <= FcitxKey_F12)
      shortcut = "F" + QString::number(sym - FcitxKey_F1 + 1);
    else if (key.states().test(KeyState::Ctrl) ||
             key.states().test(KeyState::Alt)) {
      if (sym >= FcitxKey_a && sym <= FcitxKey_z)
        shortcut = QChar(static_cast<char16_t>('A' + sym - FcitxKey_a));
      else if ((sym >= FcitxKey_A && sym <= FcitxKey_Z) ||
               (sym >= FcitxKey_0 && sym <= FcitxKey_9))
        shortcut = QChar(static_cast<char16_t>(sym));
      else if (sym == FcitxKey_space)
        shortcut = "Space";
      else if (sym == FcitxKey_Return)
        shortcut = "Enter";
    }
    if (!shortcut.isEmpty() && !key.states().test(KeyState::Super)) {
      QString prefix;
      if (key.states().test(KeyState::Ctrl))
        prefix += "Ctrl+";
      if (key.states().test(KeyState::Alt))
        prefix += "Alt+";
      if (key.states().test(KeyState::Shift))
        prefix += "Shift+";
      if (runShortcut(ic, prefix + shortcut)) {
        shortcutKeysDown_.insert(sym);
        event.filterAndAccept();
        return;
      }
    }
    if (composing_ && sym >= FcitxKey_1 && sym <= FcitxKey_9 &&
        key.states().test(KeyState::Ctrl) && key.states().test(KeyState::Alt)) {
      const int index = sym - FcitxKey_1;
      if (index < clues_.size()) {
        render(ic, command("apply-clue-chip", {{"clue", clues_.at(index)}}));
        shortcutKeysDown_.insert(sym);
        event.filterAndAccept();
      }
      return;
    }
    if (!event.isRelease() && composing_ && sym >= FcitxKey_1 &&
        sym <= FcitxKey_5 &&
        (key.states().test(KeyState::Ctrl) ||
         key.states().test(KeyState::Alt))) {
      auto index = static_cast<size_t>(sym - FcitxKey_1);
      auto action = unpack(key.states().test(KeyState::Ctrl)
                               ? vitral_pin_candidate(core_, index)
                               : vitral_erase_candidate(core_, index));
      if (!action.isEmpty()) {
        render(ic, action);
        event.filterAndAccept();
      }
      return;
    }
    if (event.isRelease() || english_ || key.states().test(KeyState::Ctrl) ||
        key.states().test(KeyState::Alt) || key.states().test(KeyState::Super)) {
      if (!event.isRelease()) {
        lastCommitCursor_ = -1;
        lastCommitBefore_.clear();
        lastCommitAfter_.clear();
      }
      return;
    }
    if (!composing_ && sym == FcitxKey_BackSpace) {
      bool coreHandledIdleDelete = false;
      const auto *buffer = surrounding(ic);
      if (active_ && ic->hasFocus() && lastCommitCursor_ >= 0 &&
          lastCommitEditor_ == editor_.load() &&
          buffer) {
        const auto &surr = *buffer;
        const int expectedCursor = lastCommitCursor_;
        const auto expectedBefore = lastCommitBefore_;
        const auto expectedAfter = lastCommitAfter_;
        lastCommitCursor_ = -1;
        lastCommitBefore_.clear();
        lastCommitAfter_.clear();
        if (surr.isValid() && surr.cursor() == surr.anchor() &&
            static_cast<int>(surr.cursor()) == expectedCursor &&
            contextBefore(ic) == expectedBefore &&
            contextAfter(ic) == expectedAfter) {
          auto action =
              unpack(vitral_process_key(core_, sym, 0, VITRAL_SWIPE_DIR_NONE));
          const int undoChars = action["undo_commit_chars"].toInt(0);
          const auto undoText = action["undo_commit_text"].toString();
          if (undoChars > 0 && !undoText.isEmpty() &&
              expectedBefore.endsWith(undoText)) {
            ic->deleteSurroundingText(-undoChars, undoChars);
            render(ic, action);
            event.filterAndAccept();
            return;
          }
          if (undoChars > 0) {
            unpack(vitral_process_key(core_, FcitxKey_Escape, 0,
                                      VITRAL_SWIPE_DIR_NONE));
          } else {
            // Core idle BackSpace already recorded notify_deleted_chars(1).
            coreHandledIdleDelete = true;
          }
        }
      } else {
        lastCommitCursor_ = -1;
        lastCommitBefore_.clear();
        lastCommitAfter_.clear();
      }
      if (!coreHandledIdleDelete && active_ && ic->hasFocus() &&
          canReportIdleDeletion(ic->capabilityFlags()))
        command("notify-deleted-chars", {{"count", 1}});
      return;
    }
    auto list = std::dynamic_pointer_cast<CommonCandidateList>(
        ic->inputPanel().candidateList());
    const auto navigation = navigateCandidate(
        sym, list ? list->size() : 0, list ? list->cursorIndex() : 0,
        hasPrev_, hasNext_, composing_, key.states().test(KeyState::Shift));
    if (navigation.handled) {
      if (navigation.page) {
        auto action = unpack(vitral_process_key(core_, navigation.page, 0,
                                               VITRAL_SWIPE_DIR_NONE));
        if (!action.isEmpty())
          render(ic, action, navigation.selectLast);
      } else if (list && list->size() > 0) {
        list->setGlobalCursorIndex(navigation.selected);
        ic->updateUserInterface(UserInterfaceComponent::InputPanel);
      }
      event.filterAndAccept();
      return;
    }
    if (list && list->size() > 0 && !key.states().test(KeyState::Shift)) {
      // The core distinguishes numeric selection from tone, time, version and palette input.
      const auto currentPreedit =
          ic->capabilityFlags().test(CapabilityFlag::Preedit)
              ? ic->inputPanel().clientPreedit().toString()
              : ic->inputPanel().preedit().toString();
      const bool paletteArgSpace =
          !currentPreedit.empty() && currentPreedit[0] == '/' &&
          currentPreedit.find(' ') != std::string::npos;
      if (sym == FcitxKey_space && list->cursorIndex() >= 0 && !paletteArgSpace) {
        list->candidate(list->cursorIndex()).select(ic);
        event.filterAndAccept();
        return;
      }
    }
    const bool editingKey = sym == FcitxKey_BackSpace ||
                            sym == FcitxKey_Return || sym == FcitxKey_Escape ||
                            sym == FcitxKey_Home || sym == FcitxKey_End ||
                            sym == FcitxKey_Delete ||
                            sym == FcitxKey_Page_Up ||
                            sym == FcitxKey_Page_Down;
    if ((sym < 32 || sym > 126) && !(composing_ && editingKey)) {
      if (!composing_) {
        lastCommitCursor_ = -1;
        lastCommitBefore_.clear();
        lastCommitAfter_.clear();
      }
      return;
    }
    if (sym == FcitxKey_space && !composing_) {
      lastCommitCursor_ = -1;
      lastCommitBefore_.clear();
      lastCommitAfter_.clear();
      if (active_ && ic->hasFocus())
        unpack(vitral_process_key(core_, FcitxKey_space, 0,
                                  VITRAL_SWIPE_DIR_NONE));
      return;
    }
    if (!composing_)
      updateContext(ic);
    bool before = composing_;
    auto action =
        unpack(vitral_process_key(core_, sym, 0, VITRAL_SWIPE_DIR_NONE));
    if (action.isEmpty())
      return;
    render(ic, action);
    if (before || composing_ || !action["commit_text"].toString().isEmpty() ||
        !action["function_action"].toString().isEmpty())
      event.filterAndAccept();
  }

private:
  QString contextBefore(InputContext *ic) const {
    const auto *buffer = surrounding(ic);
    if (!buffer) return {};
    const auto &surrounding = *buffer;
    const auto &text = surrounding.text();
    if (surrounding.cursor() == 0)
      return {};
    // Fcitx supplies a validated codepoint offset. Locate it without decoding
    // the document and convert only the UTF-8 suffix used for prediction.
    const auto cursor = utf8::nextNChar(text.cbegin(), surrounding.cursor());
    auto start = cursor;
    for (int n = 0; n < 160 && start != text.cbegin(); ++n) {
      do {
        --start;
      } while (utf8::isContinuationByte(*start));
    }
    return QString::fromUtf8(text.data() + (start - text.cbegin()), cursor - start);
  }
  QString contextAfter(InputContext *ic) const {
    const auto *buffer = surrounding(ic);
    if (!buffer) return {};
    const auto &surrounding = *buffer;
    const auto &text = surrounding.text();
    const auto cursor = utf8::nextNChar(text.data(), surrounding.cursor());
    const auto end = text.data() + text.size();
    auto finish = cursor;
    for (int n = 0; n < 80 && finish != end; ++n)
      finish = utf8::nextChar(finish);
    return QString::fromUtf8(cursor, finish - cursor);
  }
  void clearPanel(InputContext *ic) {
    ++view_;
    ic->inputPanel().reset();
    ic->updatePreedit();
    ic->updateUserInterface(UserInterfaceComponent::InputPanel);
  }

  void hint(InputContext *ic, const QString &message) {
    ic->inputPanel().setAuxDown(Text(message.toStdString()));
    ic->updateUserInterface(UserInterfaceComponent::InputPanel);
  }

  void commitText(InputContext *ic, const QString &text, int delta = 0,
                  const QJsonObject &action = {}) {
    if (!current(ic) || sensitive(ic) || text.isEmpty())
      return;
    const auto utf8Text = text.toStdString();
    const auto receipt = vitral::editor::receiptFor(action, binding());
    if (const auto cursor = vitral::editor::commitCursor(utf8Text, delta, ic->capabilityFlags()))
      ic->commitStringWithCursor(utf8Text, *cursor);
    else
      ic->commitString(utf8Text);
    if (!receipt.isEmpty() && current(ic) && !sensitive(ic) &&
        receipt["editor_epoch"].toInt() == editor_)
      command("commit-receipt", receipt);
  }

  bool predictionMatches(InputContext *ic) const {
    const auto *buffer = surrounding(ic);
    return buffer && buffer->cursor() == buffer->anchor() &&
           buffer->cursor() == predictionCursor_ &&
           predictionContext_ == contextBefore(ic) &&
           predictionContextAfter_ == contextAfter(ic);
  }

  void acceptPrediction(InputContext *ic, QString text, bool word) {
    if (!current(ic) || composing_ || handwriting_ || !predictionMatches(ic)) {
      cancelPrediction(ic);
      return;
    }
    const auto result = command(
        word ? "predict-accept-word" : "predict-accept",
        {{"id", predictionId_},
         {"text", text},
         {"unconfirmed", true},
         {"status", "DispatchedUnconfirmed"}});
    if (word)
      text = result["text"].toString();
    const bool accepted = result["accepted"].toBool();
    if (accepted) predictionId_ = 0;
    const bool valid = accepted && predictionMatches(ic);
    cancelPrediction(ic);
    if (valid && !text.isEmpty()) {
      lastCommitCursor_ = -1;
      commitText(ic, text);
      if (word) scheduleAutomaticPrediction();
    }
  }

  void showPrediction(InputContext *ic) {
    auto &panel = ic->inputPanel();
    const auto view = ++view_;
    auto list = std::make_unique<CommonCandidateList>();
    list->setPageSize(predictions_.size());
    list->setLayoutHint(CandidateLayoutHint::Horizontal);
    for (const auto &text : predictions_) {
      list->append<Choice>(text, QString(), [this, text, view](InputContext *target) {
        if (view == view_ && current(target))
          acceptPrediction(target, text, false);
      });
    }
    list->setGlobalCursorIndex(predictions_.indexOf(predictionText_));
    panel.setCandidateList(std::move(list));
    const auto flags = ic->capabilityFlags();
    if (flags.test(CapabilityFlag::FormattedPreedit) &&
        flags.test(CapabilityFlag::Preedit) && !flags.test(CapabilityFlag::ClientUnfocusCommit)) {
      Text ghost(predictionText_.toStdString(),
                 TextFormatFlags{TextFormatFlag::DontCommit, TextFormatFlag::Underline});
      ghost.setCursor(0);
      panel.setClientPreedit(ghost);
      ic->updatePreedit();
    }
    hint(ic, "方向键切换 · Tab 补全 · Shift+Tab 接受一词 · Esc 取消");
  }

  bool handlePrediction(InputContext *ic, const Key &key) {
    if (predictionText_.isEmpty() || key.states().testAny(KeyStates{KeyState::Alt, KeyState::Super}))
      return false;
    const auto sym = key.sym();
    const bool ctrl = key.states().test(KeyState::Ctrl);
    const bool shift = key.states().test(KeyState::Shift);
    if ((!ctrl && (sym == FcitxKey_Tab || sym == FcitxKey_ISO_Left_Tab)) ||
        (ctrl && !shift && sym == FcitxKey_Right)) {
      acceptPrediction(ic, predictionText_, ctrl || shift || sym == FcitxKey_ISO_Left_Tab);
      return true;
    }
    if (ctrl || shift) return false;
    if (sym == FcitxKey_Escape) {
      command("predict-dismiss", {{"id", predictionId_}, {"text", predictionText_}});
      cancelPrediction(ic);
      return true;
    }
    const int step = sym == FcitxKey_Up || sym == FcitxKey_Left ? -1 :
                     sym == FcitxKey_Down || sym == FcitxKey_Right ? 1 : 0;
    if (!step || !predictionMatches(ic)) return false;
    const auto count = predictions_.size();
    predictionText_ = predictions_.at((predictions_.indexOf(predictionText_) + step + count) % count);
    showPrediction(ic);
    return true;
  }

  void cancelPrediction(InputContext *ic) {
    ++predictionGeneration_;
    const bool scheduled = predictionTimer_ && predictionTimer_->isEnabled();
    if (scheduled) predictionTimer_->setEnabled(false);
    if (scheduled || predictionId_ != 0) {
      command("predict-cancel");
      predictionId_ = 0;
    }
    const bool visible = !predictionText_.isEmpty();
    predictionText_.clear();
    predictions_.clear();
    predictionContext_.clear();
    predictionContextAfter_.clear();
    if (ic && visible)
      clearPanel(ic);
  }
  void scheduleAutomaticPrediction() {
    if (predictionEnabled_ && predictionAuto_)
      schedulePrediction("live", predictionDelay_);
  }
  void schedulePrediction(const char *trigger, int delay) {
    if (!predictionEnabled_ || assist_ != Assist::None || handwriting_ || composing_)
      return;
    cancelPrediction(instance_->lastFocusedInputContext());
    const int epoch = editor_.load();
    const auto generation = predictionGeneration_;
    predictionPolls_ = 0;
    predictionTimer_ = instance_->eventLoop().addTimeEvent(
        CLOCK_MONOTONIC, now(CLOCK_MONOTONIC) + delay * 1000, 0,
        [this, epoch, generation, trigger](EventSourceTime *timer, uint64_t) {
          timer->setEnabled(false);
          auto *ic = instance_->lastFocusedInputContext();
          if (generation != predictionGeneration_ || epoch != editor_ || !current(ic))
            return true;
          const auto *buffer = surrounding(ic);
          if (sensitive(ic) || composing_ || handwriting_ ||
              assist_ != Assist::None || !buffer || buffer->cursor() != buffer->anchor() ||
              (predictionId_ && !predictionMatches(ic))) {
            cancelPrediction(ic);
            return true;
          }
          QJsonObject response;
          const bool submitting = predictionId_ == 0;
          if (submitting) {
            predictionCursor_ = buffer->cursor();
            predictionContext_ = contextBefore(ic);
            predictionContextAfter_ = contextAfter(ic);
            response = command("predict-request", {
                {"app_id", QString::fromStdString(ic->program().empty() ? "desktop" : ic->program())},
                {"context_before", predictionContext_},
                {"context_after", predictionContextAfter_},
                {"trigger", trigger},
                {"is_composing", false},
                {"is_password", false},
            });
          } else {
            response = command("predict-poll", {{"id", predictionId_}});
          }
          if (generation != predictionGeneration_ || epoch != editor_ || !current(ic))
            return true;
          const auto status = response["status"].toString();
          const bool upgrading = response["upgrading"].toBool(false);
          if (submitting && (status == "pending" || status == "ready"))
            predictionId_ = response["id"].toInteger();
          if (!predictionId_ || !predictionMatches(ic)) {
            cancelPrediction(ic);
            return true;
          }
          ++predictionPolls_;
          if (status == "pending" && predictionPolls_ <= 6) {
            timer->setNextInterval(100000);
            timer->setOneShot();
            return true;
          }
          if (status == "ready") {
            QStringList choices;
            auto append = [&choices](const QJsonValue &value) {
              auto text = value.toString();
              if (!text.isEmpty() && !choices.contains(text))
                choices.append(text);
            };
            append(response["text"]);
            for (const auto &candidate : response["candidates"].toArray())
              append(candidate);
            append(response["upgraded_candidate"]);
            if (!choices.isEmpty()) {
              if (!choices.contains(predictionText_))
                predictionText_ = choices.front();
              predictions_ = choices;
              showPrediction(ic);
              if (upgrading && predictionPolls_ <= 5) {
                timer->setNextInterval(100000);
                timer->setOneShot();
              }
              return true;
            }
          }
          cancelPrediction(ic);
          return true;
        });
    predictionTimer_->setOneShot();
  }
  bool runShortcut(InputContext *ic, const QString &key) {
    if (predictionEnabled_ && !composing_ && !handwriting_ && assist_ == Assist::None &&
        key.compare(predictionShortcut_, Qt::CaseInsensitive) == 0) {
      schedulePrediction("manual", 0);
      return true;
    }
    for (const auto &item : shortcuts_) {
      auto binding = item.toObject();
      if (binding["key"].toString() != key)
        continue;
      cancelPrediction(ic);
      auto action = command("shortcut-key", {{"key", key}});
      if (action.isEmpty())
        return false;
      render(ic, action);
      return true;
    }
    return false;
  }
  QJsonObject command(const char *name, const QJsonObject &args = {}) {
    auto bytes = QJsonDocument(args).toJson(QJsonDocument::Compact);
    return unpack(vitral_fcitx_command(core_, name, bytes.constData()));
  }
  enum class Assist { None, AI, Retro, Device, Receiving };
  Assist assist_ = Assist::None;
  std::unique_ptr<EventSourceTime> assistTimer_;
  QString before_, after_, selection_, query_, session_, offer_, preview_;
  QByteArray ticket_;
  int ticketPage_ = -1;
  std::unique_ptr<QTemporaryFile> ticketFile_;
  QJsonObject draft_;
  bool draftReady_ = false;
  qint64 aiId_ = 0;
  int assistEpoch_ = 0;
  unsigned int cursor_ = 0, anchor_ = 0;
  bool hadBuffer_ = false;

  bool assistMatches(InputContext *ic) const {
    if (!current(ic) || sensitive(ic) || fieldKind(ic) != field_ || assistEpoch_ != editor_ ||
        (!ic->program().empty() && QString::fromStdString(ic->program()) != appId_))
      return false;
    const auto *buffer = surrounding(ic);
    if (!buffer) return !hadBuffer_;
    return hadBuffer_ && buffer->cursor() == cursor_ && buffer->anchor() == anchor_ &&
           contextBefore(ic) == before_ && contextAfter(ic) == after_ &&
           (cursor_ == anchor_ || QString::fromStdString(buffer->selectedText()) == selection_);
  }

  void stopAssist(InputContext *ic, bool restore = false) {
    if (assist_ == Assist::None) return;
    assist_ = Assist::None;
    if (assistTimer_) assistTimer_->setEnabled(false);
    if (aiId_)
      command("ai-inline-cancel", {{"owner_id", "linux_fcitx5"}, {"id", aiId_}});
    if (!session_.isEmpty())
      command("continuum-cancel", sessionArgs());
    ticketFile_.reset();
    ticket_.clear();
    ticketPage_ = -1;
    draft_ = {};
    draftReady_ = false;
    aiId_ = 0;
    session_.clear();
    offer_.clear();
    preview_.clear();
    selection_.clear();
    query_.clear();
    before_.clear();
    after_.clear();
    if (!ic) return;
    if (restore && composing_ && current(ic) && !sensitive(ic))
      render(ic, command("candidate-state"));
    else
      clearPanel(ic);
  }

  bool beginAssist(InputContext *ic, Assist mode) {
    if (!current(ic) || sensitive(ic)) return false;
    if (handwriting_ || (composing_ && mode != Assist::Retro)) {
      hint(ic, "请先确认或取消当前输入");
      return false;
    }
    cancelPrediction(ic);
    stopAssist(ic);
    const auto *buffer = surrounding(ic);
    if (mode == Assist::AI && (!buffer || buffer->cursor() == buffer->anchor())) {
      hint(ic, "请先在支持选区读取的输入框中选中原文");
      return false;
    }
    if (mode != Assist::AI && buffer && buffer->cursor() != buffer->anchor()) {
      hint(ic, "请先取消选区");
      return false;
    }
    if (mode == Assist::Retro && !buffer && !composing_) {
      hint(ic, "当前输入框不支持读取句尾，无法回改");
      return false;
    }
    updateContext(ic);
    assist_ = mode;
    assistEpoch_ = editor_.load();
    hadBuffer_ = buffer != nullptr;
    cursor_ = buffer ? buffer->cursor() : 0;
    anchor_ = buffer ? buffer->anchor() : 0;
    before_ = contextBefore(ic);
    after_ = contextAfter(ic);
    if (mode == Assist::AI) {
      selection_ = QString::fromStdString(buffer->selectedText());
      if (selection_.isEmpty()) {
        stopAssist(ic);
        hint(ic, "无法读取选区，原文已保留");
        return false;
      }
    }
    return true;
  }

  void menu(InputContext *ic, const QString &message, const QStringList &items,
            std::function<void(InputContext *, int)> choose, bool vertical = false) {
    const auto view = ++view_;
    auto &panel = ic->inputPanel();
    panel.setCandidateList(nullptr);
    if (!items.isEmpty()) {
      auto list = std::make_unique<CommonCandidateList>();
      const int pageSize = vertical ? ergonomics::kDesktopCandidatePageSize : 6;
      list->setPageSize(pageSize);
      list->setLayoutHint(vertical ? CandidateLayoutHint::Vertical : CandidateLayoutHint::Horizontal);
      for (int i = 0; i < items.size(); ++i) {
        list->append<Choice>(items.at(i), QString::number(i % pageSize + 1) + " ",
            [this, view, choose, i](InputContext *target) {
              if (view != view_ || !current(target)) return;
              if (assistMatches(target))
                choose(target, i);
              else
                stopAssist(target, true);
            });
      }
      list->setGlobalCursorIndex(0);
      panel.setCandidateList(std::move(list));
    }
    hint(ic, message);
  }

  bool handleAssist(InputContext *ic, const Key &key) {
    if (assist_ == Assist::None) return false;
    const auto sym = key.sym();
    if (sym == FcitxKey_Escape || !assistMatches(ic)) {
      stopAssist(ic, true);
      return true;
    }
    if (key.states().testAny(KeyStates{KeyState::Ctrl, KeyState::Alt, KeyState::Super, KeyState::Shift})) {
      stopAssist(ic, true);
      return false;
    }
    if (assist_ == Assist::Retro) {
      if (sym >= FcitxKey_a && sym <= FcitxKey_z) {
        query_.append(QChar(static_cast<char16_t>(sym)));
        queryRetro(ic);
        return true;
      }
      if (sym == FcitxKey_BackSpace) {
        query_.chop(1);
        queryRetro(ic);
        return true;
      }
    }
    const bool confirm = sym == FcitxKey_space || sym == FcitxKey_Return || sym == FcitxKey_KP_Enter;
    if (assist_ == Assist::Receiving && !ticket_.isEmpty()) {
      if (sym == FcitxKey_F2) {
        exportTicket(ic);
        return true;
      }
      if (sym == FcitxKey_Left || sym == FcitxKey_Right) {
        const auto chars = QString::fromUtf8(ticket_).toStdU32String();
        constexpr int width = 36;
        const int pages = (chars.size() + width - 1) / width;
        ticketPage_ = std::clamp(ticketPage_ + (sym == FcitxKey_Left ? -1 : 1), 0, pages - 1);
        const auto page = chars.substr(ticketPage_ * width, width);
        hint(ic, QString("私密票据 %1/%2 · ← → 翻页 · ").arg(ticketPage_ + 1).arg(pages) +
                     QString::fromStdU32String(page));
        return true;
      }
    }
    if (assist_ == Assist::Receiving && confirm) {
      if (!offer_.isEmpty()) acceptOffer(ic);
      else if (!draft_.isEmpty()) takeDraft(ic);
      else if (draftReady_) {
        const auto text = preview_;
        stopAssist(ic);
        lastCommitCursor_ = -1;
        commitText(ic, text);
      }
      return true;
    }
    auto list = std::dynamic_pointer_cast<CommonCandidateList>(ic->inputPanel().candidateList());
    if (list && list->size()) {
      if (sym == FcitxKey_Left || sym == FcitxKey_Up) list->prevCandidate();
      else if (sym == FcitxKey_Right || sym == FcitxKey_Down) list->nextCandidate();
      else if (sym == FcitxKey_Page_Up) list->prev();
      else if (sym == FcitxKey_Page_Down) list->next();
      else if (confirm || (sym >= FcitxKey_1 && sym <= FcitxKey_9)) {
        const int index = confirm ? list->cursorIndex() : static_cast<int>(sym - FcitxKey_1);
        if (index >= 0 && index < list->size()) list->candidate(index).select(ic);
        return true;
      } else {
        stopAssist(ic, true);
        return false;
      }
      ic->updateUserInterface(UserInterfaceComponent::InputPanel);
      return true;
    }
    if (confirm) return true;
    stopAssist(ic, true);
    return false;
  }

  void pollAssist() {
    assistTimer_ = instance_->eventLoop().addTimeEvent(
        CLOCK_MONOTONIC, now(CLOCK_MONOTONIC) + 80000, 0,
        [this](EventSourceTime *timer, uint64_t) {
          timer->setEnabled(false);
          auto *ic = instance_->lastFocusedInputContext();
          if (!assistMatches(ic)) {
            stopAssist(current(ic) ? ic : nullptr);
            return true;
          }
          const bool running = assist_ == Assist::AI ? pollAi(ic) : pollDevice(ic);
          if (running) {
            timer->setNextInterval(80000);
            timer->setOneShot();
          }
          return true;
        });
    assistTimer_->setOneShot();
  }

  void startAi(InputContext *ic, const QJsonObject &effect, const QString &label) {
    if (!assistMatches(ic)) return;
    const auto result = command("ai-inline-start",
        vitral::editor::inlineRequest(binding(), effect, selection_, appId_));
    aiId_ = result["id"].toInteger();
    if (!aiId_) {
      stopAssist(ic);
      hint(ic, "无法启动 AI，请检查指令、模型和隐私设置");
      return;
    }
    menu(ic, label + "中… · Esc 取消", {}, {});
    pollAssist();
  }

  void inlineAi(InputContext *ic, bool translate) {
    if (sensitive(ic) || !beginAssist(ic, Assist::AI)) return;
    int han = 0, latin = 0;
    for (auto ch : selection_.toUcs4()) {
      han += QChar::script(ch) == QChar::Script_Han;
      latin += QChar::script(ch) == QChar::Script_Latin;
    }
    struct Action { QString label, mode, lang; };
    const Action en{"译为英文", "translate", "en"}, zh{"译为中文", "translate", "zh"};
    QList<Action> actions{{"润色", "polish", {}}, {"精简", "concise", {}},
                          {"专业正式", "formal", {}}, {"纠错", "fix_grammar", {}},
                          han >= latin ? en : zh, han >= latin ? zh : en};
    actions.move(4, translate ? 0 : 1);
    QStringList labels;
    for (const auto &action : actions) labels.append(action.label);
    menu(ic, "选择处理方式 · Esc 取消", labels,
         [this, actions](InputContext *target, int index) {
           const auto &action = actions.at(index);
           startAi(target, {{"mode", action.mode}, {"target_lang", action.lang}}, action.label);
         });
  }

  bool pollAi(InputContext *ic) {
    const auto result = command("ai-inline-poll", {{"owner_id", "linux_fcitx5"}, {"id", aiId_}});
    const auto status = result["status"].toString();
    const auto text = result["output_text"].toString();
    if (status == "running") {
      if (!text.isEmpty() && text != preview_) {
        preview_ = text;
        hint(ic, "生成中 · Esc 取消  " + text.right(90).simplified());
      }
      return true;
    }
    if (status != "done" || text.isEmpty()) {
      stopAssist(ic);
      hint(ic, status == "cancelled" ? "已取消" : "AI 处理失败，原文已保留");
      return false;
    }
    aiId_ = 0;
    QString message = "空格或点击替换选区 · Esc 保留原文";
    if (!result["fact_warnings"].toArray().isEmpty()) message.prepend("请核对事实 · ");
    if (result["truncated"].toBool()) message.prepend("结果已截断 · ");
    menu(ic, message, {text}, [this, text](InputContext *target, int) {
      stopAssist(target);
      lastCommitCursor_ = -1;
      commitText(target, text);
    });
    return false;
  }

  void startRetro(InputContext *ic) {
    if (beginAssist(ic, Assist::Retro))
      queryRetro(ic);
  }

  void queryRetro(InputContext *ic) {
    if (query_.isEmpty()) {
      menu(ic, "句尾纠错 · 输入要改的字词读音 · Esc 返回", {}, {});
      return;
    }
    auto args = binding();
    args.insert("query", query_);
    args.insert("text", before_);
    const auto result = command("retroactive-query", args);
    const bool active = vitral::editor::canApplyRetro(composing_, result);
    QStringList labels;
    QList<QJsonObject> edits;
    if (active || (!result["active"].isObject() && !composing_ && hadBuffer_ &&
        before_.endsWith(result["surface"].toString()))) {
      for (const auto &row : result["targets"].toArray()) {
        const auto target = row.toObject();
        for (const auto &item : target["candidates"].toArray()) {
          if (item.toString().isEmpty()) continue;
          labels.append(target["before_preview"].toString() + "【" + target["target_text"].toString()
                        + "→" + item.toString() + "】" + target["after_preview"].toString());
          auto edit = binding();
          edit.insert("composition_id", result["composition_id"]);
          edit.insert("expected_revision", result["revision"]);
          edit.insert("span_id", target["span_id"]);
          edit.insert("replacement", item);
          edits.append(edit);
        }
      }
    }
    const auto help = labels.isEmpty() ? " · 未找到匹配项" :
                      active ? " · 方向键选择，空格确认" : " · 仅预览，原文不变 · Esc 返回";
    menu(ic, "句尾纠错 · " + query_ + help,
         labels, [this, edits, labels, active](InputContext *target, int index) {
           // SurroundingText permits reading, but cannot guarantee an atomic replacement.
           if (!active) {
             menu(target, "仅预览 · " + labels.at(index) + " · Esc 返回", {}, {});
             return;
           }
           applyRetro(target, edits.at(index));
         }, true);
  }

  void applyRetro(InputContext *ic, const QJsonObject &args) {
    if (!assistMatches(ic) || !composing_) return;
    const auto result = command("retroactive-apply", args);
    const auto patch = result["patch"].toObject();
    if (patch.isEmpty() || !result["active"].isObject() || !assistMatches(ic)) {
      stopAssist(ic, true);
      hint(ic, "回改目标已失效，原文已保留");
      return;
    }
    stopAssist(ic, true);
  }

  void chooseDevice(InputContext *ic) {
    if (!beginAssist(ic, Assist::Device)) return;
    const auto state = command("continuum-state");
    QStringList labels;
    QList<QJsonObject> choices;
    if (state["available"].toBool()) {
      for (const auto &value : state["grants"].toArray()) {
        const auto grant = value.toObject();
        if (grant["revoked"].toBool()) continue;
        for (const auto &capability : grant["capabilities"].toArray()) {
          const auto cap = capability.toString();
          const auto label = vitral::editor::capabilityLabel(cap);
          if (label.isEmpty()) continue;
          labels.append(grant["device_name"].toString() + " · " + label);
          auto args = binding();
          args.insert("peer_device_id", grant["device_id"]);
          args.insert("capability", cap);
          choices.append(args);
        }
      }
    }
    if (choices.isEmpty()) {
      stopAssist(ic);
      hint(ic, state["available"].toBool() ? "请先配对手机并授权输入" : "当前隐私或离线设置不允许协同");
      return;
    }
    menu(ic, "手机协同 · 选择设备和输入方式", labels,
         [this, choices](InputContext *target, int index) {
           const auto result = command("continuum-open", choices.at(index));
           session_ = result["session_id"].toString();
           ticket_ = vitral::editor::sessionTicket(result);
           if (ticket_.isEmpty() || !boundSession(result)) {
             stopAssist(target);
             hint(target, "无法开启手机协同");
             return;
           }
           assist_ = Assist::Receiving;
           menu(target, "一次性会话票据 · " + result["ticket"].toObject()["base_url"].toString() +
                        " · → 查看私密票据 · F2 导出 JSON · Esc 取消", {}, {});
           pollAssist();
         }, true);
  }

  void exportTicket(InputContext *ic) {
    if (!ticketFile_) {
      const auto dir = QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation);
      auto file = std::make_unique<QTemporaryFile>(dir + "/vitral-XXXXXX.json");
      if (dir.isEmpty() || !file->open() || file->write(ticket_) != ticket_.size() || !file->flush()) {
        hint(ic, "无法导出一次性票据 · F2 重试 · Esc 取消");
        return;
      }
      if (file->fileName().isEmpty()) {
        hint(ic, "无法生成票据文件 · F2 重试 · Esc 取消");
        return;
      }
      file->close();
      ticketFile_ = std::move(file);
    }
    hint(ic, "一次性票据 " + ticketFile_->fileName() + " · 仅供配对手机导入 · 连接后删除");
  }

  QJsonObject sessionArgs() const {
    return vitral::editor::sessionArgs(session_, activeIcId_, assistEpoch_);
  }

  void takeDraft(InputContext *ic) {
    const auto draft = command("continuum-handoff-take", draft_)["draft"].toObject();
    if (!assistMatches(ic) || draft["draft_id"] != draft_["draft_id"] ||
        draft["base_revision"] != draft_["expected_revision"] || draft["text"].toString().isEmpty()) {
      stopAssist(ic);
      hint(ic, "草稿已失效，未上屏");
      return;
    }
    draft_ = {};
    draftReady_ = true;
    preview_ = draft["text"].toString();
    ic->inputPanel().setPreedit(Text(preview_.toStdString(), TextFormatFlag::DontCommit));
    hint(ic, "草稿预览 · 空格或回车上屏 · Esc 取消");
  }

  bool boundSession(const QJsonObject &session) const {
    const auto editor = session["binding"].toObject();
    return session["session_id"].toString() == session_ &&
           editor["editor_epoch"].toInteger(-1) == assistEpoch_ &&
           editor["editor_id"].toString() == activeIcId_ && !editor["is_sensitive"].toBool(true);
  }

  bool pollDevice(InputContext *ic) {
    const auto result = command("continuum-poll", sessionArgs());
    const auto session = result["session"].toObject();
    const auto state = session["state"].toString();
    if (!boundSession(session) || (state != "pending" && state != "active" && state != "offer_ready")) {
      stopAssist(ic);
      hint(ic, "手机协同已结束");
      return false;
    }
    if (state != "pending" && !ticket_.isEmpty()) {
      ticketFile_.reset();
      ticket_.clear();
      hint(ic, "手机已连接 · Esc 取消");
    }
    QString text = preview_;
    for (const auto &value : result["events"].toArray()) {
      const auto event = value.toObject();
      if (event["session_id"].toString() != session_) continue;
      const auto payload = event["payload"].toObject();
      const auto type = payload["type"].toString();
      if (event["type"] == "draft" && session["capability"] == "draft_handoff") {
        draft_ = sessionArgs();
        draft_.insert("draft_id", event["draft_id"]);
        draft_.insert("expected_revision", event["revision"]);
        hint(ic, "收到手机草稿 · 空格接收并预览 · Esc 拒绝");
      }
      if (type == "clue_hint") {
        const auto clue = payload["clue_text"].toString();
        hint(ic, "手机线索 · " + clue + " " + payload["radical"].toString() + " · Esc 返回");
      }
      if (type == "preview_text") text = payload["text"].toString();
    }
    const auto pending = session["pending_offer"].toArray();
    const auto id = state == "offer_ready" ? pending.at(0).toString() : QString();
    if (!id.isEmpty()) text = pending.at(1).toString();
    if (text == preview_ && id == offer_) return true;
    preview_ = text;
    offer_ = id;
    ic->inputPanel().setPreedit(Text(text.toStdString(), TextFormatFlag::DontCommit));
    hint(ic, id.isEmpty() ? "手机输入中 · Esc 取消" : "空格或回车确认 · Esc 取消");
    return true;
  }

  void acceptOffer(InputContext *ic) {
    if (!assistMatches(ic) || offer_.isEmpty()) return;
    auto args = sessionArgs();
    args.insert("commit_id", offer_);
    const auto result = command("continuum-accept-offer", args);
    if (result.isEmpty()) {
      stopAssist(ic);
      hint(ic, "协同内容已失效，未上屏");
      return;
    }
    const bool dispatch = assistMatches(ic) && vitral::editor::matchesOffer(args, result, preview_);
    // Detach before dispatch: a synchronous surrounding-text update must not cancel the pending ack.
    session_.clear();
    if (assistTimer_) assistTimer_->setEnabled(false);
    if (dispatch) {
      lastCommitCursor_ = -1;
      ic->commitString(result["commit_text"].toString().toStdString());
    }
    args.insert("applied", false);
    if (dispatch) {
      args.insert("status", "DispatchedUnconfirmed");
    }
    const auto ack = command("continuum-commit-ack", args);
    const bool unconfirmed = ack["unconfirmed"].toBool();
    if (!ack["applied"].toBool() && !unconfirmed) command("continuum-cancel", args);
    stopAssist(ic);
    if (!dispatch) hint(ic, "协同内容已变化，未上屏");
    else if (unconfirmed) hint(ic, "已派发到编辑器（未获写入回执，可按需重试）");
    else if (!ack["applied"].toBool()) hint(ic, "已发送到编辑器，手机回执失败，请勿重复提交");
  }

  void setPanelTheme(const QJsonObject &settings) {
    const auto theme = settings["theme"].toString();
    panelTheme_ = theme == "light" ? 1 : theme == "dark" ? 2 : 0;
  }
  void readPredictionSettings(const QJsonObject &settings) {
    predictionDelay_ = std::clamp(settings["prediction_delay_ms"].toInt(380), 150, 2000);
    predictionEnabled_ = settings["prediction_enabled"].toBool(true);
    predictionAuto_ = settings["prediction_trigger_mode"] == "auto";
    predictionShortcut_ = settings["prediction_shortcut"].toString().trimmed();
    if (predictionShortcut_.isEmpty()) predictionShortcut_ = "Ctrl+Alt+Space";
  }
  void applyAppearance(const QJsonObject &settings) {
    setPanelTheme(settings);
    readPredictionSettings(settings);
    cancelPrediction(instance_->lastFocusedInputContext());
    shortcuts_ = command("shortcuts-state")["bindings"].toArray();
    shiftHeld_ = false;
    auto *ui = instance_->addonManager().addon("classicui");
    if (!ui || !ui->getConfig())
      return;
    RawConfig cfg;
    ui->getConfig()->save(cfg);
    auto theme = settings["theme"].toString("system");
    cfg["Theme"] = theme == "dark" ? "Vitral" : "Vitral-Light";
    cfg["DarkTheme"] = "Vitral";
    cfg["UseDarkTheme"] = theme == "system" ? "True" : "False";
    auto points =
        std::clamp(settings["candidate_font_px"].toInt(16), 13, 22) * 0.75;
    cfg["Font"] = "Sans " + QString::number(points).toStdString();
    ui->setConfig(cfg);
  }

  std::string subModeLabelImpl(const InputMethodEntry &,
                               InputContext &) override {
    return english_ ? "En" : "中";
  }
  void selectCandidate(InputContext *ic, const QJsonObject &candidate) {
    cancelPrediction(ic);
    const auto index = candidate["index"].toInt();
    QJsonObject args{{"idx", index}};
    for (const auto *key : {"candidate_id", "snapshot_revision"})
      if (candidate[key].toInteger() > 0) args.insert(key, candidate[key]);
    // Only legacy snapshots lack identity. Never retry a rejected checked selection by index.
    auto action = args.size() > 1 ? command("select-candidate-checked", args)
                                  : unpack(vitral_select_candidate(core_, index));
    if (action.isEmpty()) {
      render(ic, command("candidate-state"));
      return;
    }
    if (!vitral::editor::canCommit(candidate))
      action.remove("commit_text");
    render(ic, action);
  }

  void render(InputContext *ic, const QJsonObject &action, bool selectLast = false) {
    if (action.isEmpty()) return;
    english_ = action["lang_mode"].toString() == "en";
    if (sensitive(ic)) return;
    const auto function = action["function_action"].toString();
    const bool clipboardCommit = action["clipboard_commit"].toBool(false);
    auto commit = function.isEmpty() ? action["commit_text"].toString() : QString();
    const int delta = action["cursor_delta"].toInt();
    if (!commit.isEmpty()) {
      const auto commitUtf8 = commit.toStdString();
      const auto *buffer = surrounding(ic);
      if (!clipboardCommit && composing_ && delta == 0 && buffer &&
          buffer->cursor() == buffer->anchor()) {
        const auto start = buffer->cursor();
        lastCommitCursor_ =
            static_cast<int>(start + utf8::length(commitUtf8));
        lastCommitEditor_ = editor_.load();
        // Capture full surrounding snippet so Wayland per-paragraph offsets cannot alias another paragraph.
        auto beforeNow = contextBefore(ic);
        beforeNow.append(commit);
        if (beforeNow.size() > 160)
          beforeNow = beforeNow.right(160);
        lastCommitBefore_ = beforeNow;
        lastCommitAfter_ = contextAfter(ic);
      } else {
        lastCommitCursor_ = -1;
        lastCommitBefore_.clear();
        lastCommitAfter_.clear();
      }
      commitText(ic, commit, delta, action);
    }
    auto preedit = action["preedit"].toObject();
    auto text = preedit["text"].toString().toStdString();
    composing_ = !text.empty();
    if (composing_ || clipboardCommit) cancelPrediction(ic);
    else if (!commit.isEmpty()) scheduleAutomaticPrediction();
    const auto page = action["page"].toObject();
    hasPrev_ = page["has_prev"].toBool();
    hasNext_ = page["has_next"].toBool();
    auto &panel = ic->inputPanel();
    panel.reset();
    const auto view = ++view_;
    clues_.clear();
    QStringList chips;
    for (const auto &item : action["clue_chips"].toArray()) {
      const auto label = item.toObject()["label"].toString();
      if (label.isEmpty()) continue;
      clues_.append(label);
      chips.append(QString("%1 [%2]").arg(clues_.size()).arg(label));
      if (clues_.size() == 9) break;
    }
    if (!chips.isEmpty())
      panel.setAuxDown(Text(("Ctrl+Alt+" + chips.join("  ")).toStdString()));
    Text marked(text, TextFormatFlag::Underline);
    marked.setCursor(std::clamp(preedit["cursor_utf8"].toInt(), 0,
                                static_cast<int>(text.size())));
    if (ic->capabilityFlags().test(CapabilityFlag::Preedit))
      panel.setClientPreedit(marked);
    else
      panel.setPreedit(marked);
    auto list = std::make_unique<PagedCandidateList>(
        hasPrev_, hasNext_, [this, ic, view](KeySym key) {
          if (view != view_ || !current(ic) || sensitive(ic)) return;
          auto action =
              unpack(vitral_process_key(core_, key, 0, VITRAL_SWIPE_DIR_NONE));
          if (!action.isEmpty())
            render(ic, action);
        });
    list->setPageSize(ergonomics::kDesktopCandidatePageSize);
    list->setLayoutHint(CandidateLayoutHint::Horizontal);
    for (const auto &item : action["candidates"].toArray()) {
      auto candidate = item.toObject();
      if (candidate.contains("quick_paste_id")) continue;
      const auto effect = candidate["effect"].toObject();
      if (candidate["text"].toString().isEmpty() && !effect.isEmpty()) {
        if (effect["type"].toString() == "ai_transform") {
          ic->updatePreedit();
          if (beginAssist(ic, Assist::AI))
            startAi(ic, effect, effect["mode"] == "fix_grammar" ? "纠错" : "AI 处理");
        } else if (effect["type"].toString() == "patch_span")
          startRetro(ic);
        return;
      }
      list->append<Choice>(candidate, [this, candidate, view](InputContext *context) {
        if (view == view_ && current(context) && !sensitive(context))
          selectCandidate(context, candidate);
      });
    }
    if (list->size()) {
      list->setGlobalCursorIndex(selectLast ? list->size() - 1 : 0);
      panel.setCandidateList(std::move(list));
    }
    ic->updatePreedit();
    ic->updateUserInterface(UserInterfaceComponent::InputPanel);
    if (!function.isEmpty())
      ic->updateUserInterface(UserInterfaceComponent::StatusArea);
    if (function == "retroactive_fix")
      startRetro(ic);
    else if (function == "continuum_assist")
      chooseDevice(ic);
    else if (function == "settings")
      QProcess::startDetached("vitral-desktop", {});
    else if (function == "clipboard" || function == "lookup" ||
             function == "handwriting") {
      function_ = function == "clipboard" ? 1 : function == "lookup" ? 2 : 3;
      functionEditor_ = editor_.load();
      ++functionSerial_;
    }
  }

  Instance *instance_;
  SimpleAction fileboxAction_;
  EventDispatcher dispatcher_;
  std::unique_ptr<EventSourceTime> predictionTimer_;
  QString predictionText_, predictionContext_, predictionContextAfter_;
  QStringList predictions_, clues_;
  unsigned int predictionCursor_ = 0;
  qint64 predictionId_ = 0;
  int predictionDelay_ = 380, predictionPolls_ = 0;
  int lastCommitCursor_ = -1, lastCommitEditor_ = 0;
  QString lastCommitBefore_, lastCommitAfter_;
  uint64_t predictionGeneration_ = 0;
  QString predictionShortcut_;
  bool predictionEnabled_ = true, predictionAuto_ = false;
  std::mutex activeIcMutex_;
  QString activeIcId_;
  std::unique_ptr<DesktopControl> control_;
  std::unique_ptr<HandlerTableEntry<EventHandler>> capabilityWatch_, surroundingWatch_;
  VitralEngine *core_ = nullptr;
  quint64 view_ = 0;
  bool handwriting_ = false;
  QString field_, appId_;
  bool composing_ = false, hasPrev_ = false, hasNext_ = false;
  qint64 panelPid_ = 0;
  std::atomic<bool> english_{false}, active_{false}, lastFocusSensitive_{false};
  std::atomic<int> activity_{0}, editor_{0}, panelTheme_{0};
  bool shiftHeld_ = false;
  QJsonArray shortcuts_;
  std::set<uint32_t> shortcutKeysDown_;
  std::atomic<int> function_{0}, functionSerial_{0}, functionEditor_{-1};
};

class Factory final : public AddonFactory {
  AddonInstance *create(AddonManager *manager) override {
    return new Engine(manager->instance());
  }
};
} // namespace
FCITX_ADDON_FACTORY_V2_BACKWARDS(vitral, Factory)
