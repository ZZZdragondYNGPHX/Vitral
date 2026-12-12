#include "editor.hpp"
#include <QDebug>

using namespace vitral::editor;
using fcitx::CapabilityFlag;

int main() {
  if (canRead(CapabilityFlag::NoFlag) ||
      canRead({CapabilityFlag::SurroundingText, CapabilityFlag::Sensitive}) ||
      canRead({CapabilityFlag::SurroundingText, CapabilityFlag::Password}) ||
      !canRead(CapabilityFlag::SurroundingText))
    qFatal("Surrounding text privacy gate failed");

  constexpr auto supported = CapabilityFlag::CommitStringWithCursor;
  if (commitCursor("😀（ ）", -1, supported) != 3 ||
      commitCursor("（𠀀）", -2, supported) != 1 ||
      commitCursor("()", -2, supported) != 0 ||
      commitCursor("()", -3, supported) || commitCursor("()", 0, supported) ||
      commitCursor("()", -1, CapabilityFlag::NoFlag))
    qFatal("Invalid cursor position or capability fallback");

  if (!canCommit({{"text", "你好"}}) || canCommit({{"function_action", "settings"}}))
    qFatal("Invalid legacy candidate handling");
  for (const auto *type : {"run_shortcut", "patch_span", "ai_transform", "open_continuum",
                           "insert_hole", "complete_command", "unknown"})
    if (canCommit({{"effect", QJsonObject{{"type", type}}}}))
      qFatal("Action accepted as text: %s", type);
  for (const auto *type : {"commit_text", "insert_template", "insert_entity", "eval_result"})
    if (!canCommit({{"effect", QJsonObject{{"type", type}}}}))
      qFatal("Text candidate rejected: %s", type);

  const QJsonObject binding{{"editor_id", "editor"}, {"editor_epoch", 42}};
  QJsonObject action{{"commit_id", 9007199254740993LL}, {"composition_revision", 0},
                     {"is_partial", true}, {"commit_text", "好"}};
  const auto receipt = receiptFor(action, binding);
  if (receipt["status"] != "DispatchedUnconfirmed" || receipt["text"] != "好" ||
      receipt["commit_id"].toInteger() != 9007199254740993LL ||
      receipt["composition_revision"].toInteger(-1) != 0 || !receipt["is_partial"].toBool() ||
      receipt["editor_id"] != "editor" || receipt["editor_epoch"].toInt() != 42)
    qFatal("Incomplete or misleading dispatch receipt");
  for (const auto *key : {"commit_id", "composition_revision", "is_partial", "commit_text"}) {
    auto incomplete = action;
    incomplete.remove(key);
    if (!receiptFor(incomplete, binding).isEmpty()) qFatal("Incomplete stamp accepted");
  }
  action.insert("editor_epoch", 41);
  if (!receiptFor(action, binding).isEmpty()) qFatal("Stale receipt accepted");
  action.insert("editor_epoch", 42);
  action.insert("clipboard_commit", true);
  if (!receiptFor(action, binding).isEmpty()) qFatal("Clipboard receipt leaked");

  const auto fix = inlineRequest(binding, {{"mode", "fix_grammar"}}, "原文", "app");
  const auto ai = inlineRequest(binding, {{"mode", "custom"}, {"instruction", "保留 A & B"}}, "原文", "app");
  if (fix["mode"] != "fix_grammar" || ai["mode"] != "custom" ||
      ai["custom_instruction"] != "保留 A & B" || ai["text"] != "原文" ||
      ai["editor_epoch"].toInt() != 42 || ai["app_id"] != "app")
    qFatal("AI command lost its mode, selection or instruction");

  const QJsonObject active{{"active", QJsonObject{}}};
  if (!canApplyRetro(true, active) || canApplyRetro(false, active) ||
      canApplyRetro(false, {}) || canApplyRetro(true, {}))
    qFatal("Only active preedit can be modified");

  for (const auto *cap : {"voice_mic", "handwriting_pad", "clue_assist", "draft_handoff"})
    if (capabilityLabel(cap).isEmpty()) qFatal("Missing supported capability");
  if (!capabilityLabel("ocr_scanner").isEmpty() || !capabilityLabel("unknown").isEmpty())
    qFatal("Unsupported capability exposed");
  QJsonObject session{{"session_id", "s"}, {"binding", binding}, {"state", "pending"},
                      {"target_device_id", "desktop"}, {"expires_at_ms", 12345},
                      {"peer_device_id", "phone"}, {"capability", "voice_mic"}};
  const QJsonObject grant{{"device_id", "phone"}, {"revoked", false},
                          {"shared_secret_hex", QString(64, 'a')}, {"capabilities", QJsonArray{"voice_mic"}}};
  const QJsonObject ticket{{"session_id", "s"}, {"session", session}, {"grant", grant},
                           {"base_url", "http://192.0.2.1"}, {"expires_at_ms", 12345}};
  session.insert("schema_version", 1);
  session.insert("ticket", ticket);
  if (QJsonDocument::fromJson(sessionTicket(session)).object() != ticket)
    qFatal("Incomplete session ticket export");
  for (const auto *key : {"base_url", "session", "grant"}) {
    auto bad = ticket;
    bad.remove(key);
    session.insert("ticket", bad);
    if (!sessionTicket(session).isEmpty()) qFatal("Malformed ticket exported");
  }
  session.insert("ticket", ticket);
  session.insert("session_id", "other");
  if (!sessionTicket(session).isEmpty()) qFatal("Cross-session ticket exported");
  auto request = sessionArgs("s", "editor", 42);
  if (request["session_id"] != "s" || request["editor_epoch"].toInt() != 42 ||
      request["editor_id"] != "editor") qFatal("Missing session binding");
  request.insert("commit_id", "offer");
  QJsonObject accepted{{"session_id", "s"}, {"commit_id", "offer"}, {"commit_text", "手机"}};
  if (!matchesOffer(request, accepted, "手机") || matchesOffer(request, accepted, "旧内容"))
    qFatal("Invalid offer preview check");
  for (const auto *key : {"session_id", "commit_id", "commit_text"}) {
    auto bad = accepted;
    bad.insert(key, "other");
    if (matchesOffer(request, bad, "手机")) qFatal("Stale offer accepted");
  }

  const QString before = "😀林言明天见𠀀";
  const QJsonObject args{{"composition_id", 3}, {"expected_revision", 5}, {"replacement", "妍"}};
  QJsonObject patch = args;
  patch.insert("expected_full_text", before);
  patch.insert("expected_span_text", "言");
  patch.insert("utf16_range", QJsonArray{3, 4});
  patch.insert("keep_cursor_at_end", true);
  const QJsonObject result{{"text", "😀林妍明天见𠀀"}, {"patch", patch}};
  const auto edit = verifiedSuffix(before, 7, args, result);
  if (!edit || edit->count != 5 || edit->text != "妍明天见𠀀")
    qFatal("Replacement must preserve the suffix and count Unicode scalars");
  if (verifiedSuffix(before, 4, args, result) || verifiedSuffix(before + "!", 8, args, result) ||
      verifiedSuffix(before, 7, args, {}))
    qFatal("Stale or missing surrounding text accepted");
  const QJsonObject invalid{{"composition_id", 4}, {"expected_revision", 6},
                            {"utf16_range", QJsonArray{1, 4}}, {"expected_span_text", "岩"},
                            {"replacement", "研"}, {"keep_cursor_at_end", false}};
  for (auto it = invalid.begin(); it != invalid.end(); ++it) {
    auto stale = patch;
    stale.insert(it.key(), it.value());
    auto response = result;
    response.insert("patch", stale);
    if (verifiedSuffix(before, 7, args, response))
      qFatal("Invalid patch accepted: %s", qPrintable(it.key()));
  }
}
