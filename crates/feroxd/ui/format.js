// Numbers and dates written for people.

import { lang } from "./i18n.js";

const UNITS = {
  en: ["B", "KiB", "MiB", "GiB", "TiB", "PiB"],
  fr: ["o", "Kio", "Mio", "Gio", "Tio", "Pio"],
};

/** 1536 -> "1.5 KiB" (binary units, as the system counts them). */
export function size(bytes) {
  const units = UNITS[lang()] || UNITS.en;
  if (!Number.isFinite(bytes) || bytes < 0) return "?";
  if (bytes < 1024) return `${bytes} ${units[0]}`;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = value >= 100 ? 0 : 1;
  return `${value.toLocaleString(lang(), { minimumFractionDigits: digits, maximumFractionDigits: digits })} ${units[unit]}`;
}

export function kib(value) {
  return size(value * 1024);
}

/** Seconds -> "2 d 3 h" / "5 h 12 min" / "3 min". */
export function duration(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) return "?";
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const d = lang() === "fr" ? "j" : "d";
  if (days > 0) return `${days} ${d} ${hours} h`;
  if (hours > 0) return `${hours} h ${minutes} min`;
  if (minutes > 0) return `${minutes} min`;
  return `${Math.floor(seconds)} s`;
}

/** A ratio between 0 and 1 as a percentage that can be put in a style. */
export function percent(part, total) {
  if (!total || total <= 0) return 0;
  return Math.max(0, Math.min(100, (part / total) * 100));
}

/** "2026-11-28T00:03:03Z" -> "00:03:03" today, "11-28 00:03:03" otherwise (the journal writes UTC). */
export function time(iso) {
  if (typeof iso !== "string") return "";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  const now = new Date();
  const clock = date.toLocaleTimeString(lang(), { hour12: false });
  if (date.toDateString() === now.toDateString()) return clock;
  return `${date.toLocaleDateString(lang(), { month: "2-digit", day: "2-digit" })} ${clock}`;
}

export function number(value, digits = 2) {
  return Number(value).toLocaleString(lang(), { minimumFractionDigits: digits, maximumFractionDigits: digits });
}
