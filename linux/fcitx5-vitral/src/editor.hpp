#pragma once

#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <fcitx-utils/capabilityflags.h>
#include <fcitx-utils/utf8.h>
#include <optional>

namespace vitral::editor {
inline bool canRead(fcitx::CapabilityFlags flags) {
  return !flags.testAny(fcitx::CapabilityFlag::PasswordOrSensitive) &&
         flags.test(fcitx::CapabilityFlag::SurroundingText);
}

inline std::optional<size_t> commitCursor(const std::string &text, int delta,
                                          fcitx::CapabilityFlags flags) {
  if (delta >= 0 || !flags.test(fcitx::CapabilityFlag::CommitStringWithCursor))
    return {};
  const auto cursor = static_cast<qint64>(fcitx::utf8::length(text)) + delta;
  if (cursor < 0) return {};
  return static_cast<size_t>(cursor);
}

inline bool canCommit(const QJsonObject &candidate) {
  if (candidate["function_action"].isString()) return false;
  const auto effect = candidate["effect"];
  if (effect.isUndefined() || effect.isNull()) return true;
  const auto type = effect.toObject()["type"].toString();
  return type == "commit_text" || type == "insert_entity" ||
         type == "insert_template" || type == "eval_result";
}

inline bool canApplyRetro(bool composing, const QJsonObject &result) {
  return composing && result["active"].isObject();
}

inline QJsonObject sessionArgs(const QString &session, const QString &editor, int epoch) {
  return {{"session_id", session}, {"editor_id", editor}, {"editor_epoch", epoch}};
}

inline QJsonObject receiptFor(const QJsonObject &action, QJsonObject binding) {
  if (action["clipboard_commit"].toBool() || action["commit_id"].toInteger() <= 0 ||
      action["composition_revision"].toInteger(-1) < 0 || !action["is_partial"].isBool() ||
      action["commit_text"].toString().isEmpty())
    return {};
  for (const auto *key : {"editor_id", "editor_epoch"})
    if (action.contains(key) && action[key] != binding[key]) return {};
  for (const auto *key : {"commit_id", "composition_revision", "is_partial"})
    binding.insert(key, action[key]);
  binding.insert("text", action["commit_text"]);
  binding.insert("status", "DispatchedUnconfirmed");
  return binding;
}

inline QJsonObject inlineRequest(QJsonObject binding, const QJsonObject &effect,
                                 const QString &selection, const QString &app) {
  binding.insert("owner_id", "linux_fcitx5");
  binding.insert("app_id", app);
  binding.insert("text", selection);
  binding.insert("mode", effect["mode"]);
  binding.insert("target_lang", effect["target_lang"]);
  binding.insert("custom_instruction", effect["instruction"]);
  return binding;
}

inline QString capabilityLabel(const QString &cap) {
  if (cap == "voice_mic") return "语音";
  if (cap == "handwriting_pad") return "手写";
  if (cap == "clue_assist") return "输入线索";
  if (cap == "draft_handoff") return "草稿接力";
  return {};
}

inline QByteArray sessionTicket(const QJsonObject &result) {
  const auto ticket = result["ticket"].toObject();
  const auto session = ticket["session"].toObject();
  // The command envelope also carries schema_version, unlike the embedded session.
  for (const auto *key : {"session_id", "binding", "peer_device_id", "target_device_id",
                          "capability", "expires_at_ms", "state"})
    if (!session.contains(key) || session[key] != result[key]) return {};
  const auto grant = ticket["grant"].toObject();
  if (ticket["base_url"].toString().isEmpty() ||
      grant["shared_secret_hex"].toString().size() != 64 || grant["revoked"].toBool(true) ||
      grant["device_id"] != result["peer_device_id"] ||
      grant["capabilities"].toArray() != QJsonArray{result["capability"]} ||
      capabilityLabel(result["capability"].toString()).isEmpty() || result["state"] != "pending" ||
      result["session_id"].toString().isEmpty() ||
      ticket["session_id"] != result["session_id"])
    return {};
  return QJsonDocument(ticket).toJson(QJsonDocument::Compact);
}

inline bool matchesOffer(const QJsonObject &args, const QJsonObject &result,
                         const QString &preview) {
  return !preview.isEmpty() && result["commit_text"].toString() == preview &&
         result["session_id"] == args["session_id"] && result["commit_id"] == args["commit_id"];
}

struct SuffixEdit {
  int count;
  QString text;
};

// Fcitx cannot insert at an offset. Preserve the unchanged tail and convert
// the core's UTF-16 range to a codepoint count for deleteSurroundingText.
inline std::optional<SuffixEdit> verifiedSuffix(const QString &before, unsigned cursor,
                                                const QJsonObject &args,
                                                const QJsonObject &result) {
  const auto patch = result["patch"].toObject();
  const auto range = patch["utf16_range"].toArray();
  const int start = range.at(0).toInt(-1), end = range.at(1).toInt(-1);
  const auto replacement = patch["replacement"].toString();
  if (!args["composition_id"].isDouble() || !args["expected_revision"].isDouble() ||
      patch["composition_id"] != args["composition_id"] ||
      patch["expected_revision"] != args["expected_revision"] ||
      patch["expected_full_text"].toString() != before ||
      !patch["keep_cursor_at_end"].toBool() || range.size() != 2 ||
      start < 0 || end <= start || end > before.size() ||
      before.at(start).isLowSurrogate() || before.at(end - 1).isHighSurrogate() ||
      before.mid(start, end - start) != patch["expected_span_text"].toString() ||
      replacement.isEmpty() || replacement != args["replacement"].toString())
    return {};
  const auto suffix = replacement + before.mid(end);
  if (before.left(start) + suffix != result["text"].toString()) return {};
  const int count = before.mid(start).toUcs4().size();
  if (count <= 0 || static_cast<unsigned>(count) > cursor) return {};
  return SuffixEdit{count, suffix};
}
} // namespace vitral::editor
