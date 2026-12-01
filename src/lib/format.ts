// Every label made from the numbers Rust sends: progress, sizes, times and group names, plus the name a
// picked program suggests. The words come from the language files; `node --test scripts/` loads it as plain TypeScript.

import { oneDecimal, t } from './i18n.ts'
import type { JournalEntry, Progress } from './bindings.ts'

export type { Progress }

/** `id` is a group id from Rust's `view::group`, in its order per sort, and `favorites` and `allGames` from `view::favorites_first`. */
/** A running game's first launch that still sets up, with the umu or Proton download's percent while its Play fetches one. */
export const settingUpLabel = (percent: number | null = null) =>
  percent === null ? t('busy.settingUp') : t('busy.settingUpPercent', { percent: `${percent}%` })

export const groupLabel = (id: string) => t(`group.${id}`)

const KB = 1024
const MB = 1024 * KB
const GB = 1024 * MB
const gb = (bytes: number) => oneDecimal(bytes / GB)
const percent = (p: Progress) => `${Math.round(p.fraction * 100)}%`
/** "45 min", "1 h 20 min". */
export const hoursMinutes = (minutes: number) =>
  minutes < 60 ? t('time.minutes', { n: minutes }) : t('time.hoursMinutes', { h: Math.floor(minutes / 60), m: minutes % 60 })
/** " · 13 s left", " · 2 min left" (rounded up), " · 1 h 20 min left"; empty while unknown. */
function left(secs: number | null): string {
  if (secs === null) return ''
  const time = secs < 60 ? t('time.seconds', { n: secs }) : secs < 3600 ? t('time.minutes', { n: Math.ceil(secs / 60) }) : hoursMinutes(Math.floor(secs / 60))
  return ` · ${t('progress.left', { time })}`
}
const verifying = (p: Progress) => t('progress.verify', { percent: percent(p), done: p.doneFiles ?? 0, total: p.totalFiles ?? 0 })

/** The compact line (Downloads popover): "50% · 0.7 GB · 13 s left", "Repairing 50% · …", "Verifying 40% · 120 of 300 files". */
export function progressShort(p: Progress): string {
  if (p.action === 'verify') return verifying(p)
  const head = p.action === 'repair' ? t('progress.repair', { percent: percent(p) }) : percent(p)
  return `${head} · ${t('size.gb', { size: gb(p.doneBytes ?? 0) })}${left(p.secsLeft)}`
}

/** The game page's line: "Downloading 50% · 0.7 of 1.9 GB · 1 min left" (Steam), "Installing 50% · 0.7 GB downloaded · 13 s left". */
export function progressLong(p: Progress): string {
  if (p.action === 'verify') return verifying(p)
  const done = gb(p.doneBytes ?? 0)
  const bytes = p.totalBytes === null ? t('progress.downloaded', { done }) : t('progress.of', { done, total: gb(p.totalBytes) })
  return `${t(`progress.${p.action}`, { percent: percent(p) })} · ${bytes}${left(p.secsLeft)}`
}

/** "27.3 GB", "1.1 TB" from 1 TB, whole megabytes under 1 GB, whole kilobytes (rounded up, so only empty is "0 KB") under 1 MB. */
export function sizeLabel(bytes: number): string {
  if (bytes < MB) return t('size.kb', { size: Math.ceil(bytes / KB) })
  if (bytes < GB) return t('size.mb', { size: Math.floor(bytes / MB) })
  if (bytes < 1024 * GB) return t('size.gb', { size: gb(bytes) })
  return t('size.tb', { size: oneDecimal(bytes / (1024 * GB)) })
}

/** Playtime tile: "Never played", "45 min", "15 h 3 min". */
export function playtimeLabel(minutes: number): string {
  return minutes === 0 ? t('playtime.never') : hoursMinutes(minutes)
}

/** Last played tile, by local calendar days, then calendar months: "Today", "Yesterday", "12 days ago", "2 months ago". */
export function lastPlayedLabel(at: number, now = Date.now() / 1000): string {
  const then = new Date(Math.min(at, now) * 1000)
  const today = new Date(now * 1000)
  // Each local date as a UTC midnight, so a 23 or 25 hour day still counts as one.
  const date = (d: Date) => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate())
  const days = (date(today) - date(then)) / 86_400_000
  if (days === 0) return t('lastPlayed.today')
  if (days === 1) return t('lastPlayed.yesterday')
  if (days < 30) return t('lastPlayed.days', { n: days })
  const months = (today.getFullYear() - then.getFullYear()) * 12 + today.getMonth() - then.getMonth() - (today.getDate() < then.getDate() ? 1 : 0)
  if (months < 12) return t('lastPlayed.months', { n: Math.max(1, months) })
  return t('lastPlayed.years', { n: Math.floor(months / 12) })
}

/** Saves tab: "Synced just now", "Synced 5 min ago", "Synced 3 h ago", "Synced 2 days ago", or "Not synced yet". */
export function syncedLabel(at: number | null, now = Date.now() / 1000): string {
  if (at === null) return t('synced.never')
  const s = Math.max(0, Math.floor(now - at))
  if (s < 60) return t('synced.justNow')
  if (s < 3_600) return t('synced.minutes', { n: Math.floor(s / 60) })
  if (s < 86_400) return t('synced.hours', { n: Math.floor(s / 3_600) })
  return t('synced.days', { n: Math.floor(s / 86_400) })
}

/** How long to beat: "32 h" (nearest hour), "45 min" under an hour. */
export function ttbLabel(secs: number): string {
  return secs < 3600 ? t('time.minutes', { n: Math.floor(secs / 60) }) : t('time.hours', { n: Math.floor((secs + 1800) / 3600) })
}

/** The name the Add a game dialog suggests for a program: its file name without the extension. */
export function nameFromExe(path: string): string {
  const file = path.split(/[\\/]/).pop() ?? ''
  return file.replace(/\.[^.]*$/, '')
}

/** A Proton build's folder name as people say it: "proton-cachyos-11.0-20261015-slr-x86_64_v3" is "Proton-CachyOS 11.0 (v3)",
 * "GE-Proton11-12-x86_64" is "GE-Proton11-12". Any other name stays as it is. */
export function protonName(folder: string): string {
  const cachy = /^proton-cachyos-([\d.]+)-\d+(?:-slr)?-x86_64(?:_(v\d))?$/i.exec(folder)
  if (cachy) return `Proton-CachyOS ${cachy[1]}${cachy[2] ? ` (${cachy[2]})` : ''}`
  return folder.replace(/^(GE-Proton[\d-]+?)-x86_64$/, '$1')
}

/** "28 Nov 2026" for a day stored as its UTC midnight in unix seconds. */
export function dayLabel(secs: number): string {
  const d = new Date(secs * 1000)
  return t('date.dayMonthYear', { day: d.getUTCDate(), month: t(`date.month${d.getUTCMonth() + 1}`), year: d.getUTCFullYear() })
}

/** The local calendar day of a moment in ms, as that day's UTC midnight in unix seconds. */
export function localDay(ms: number): number {
  const d = new Date(ms)
  return Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 1000
}

/** A day as a date field's value ("2026-11-28"), and back; an empty or broken value is null. */
export const dayValue = (secs: number) => new Date(secs * 1000).toISOString().slice(0, 10)
export function fromDayValue(value: string): number | null {
  const ms = Date.parse(`${value}T00:00:00Z`)
  return /^\d{4}-\d{2}-\d{2}$/.test(value) && !Number.isNaN(ms) ? ms / 1000 : null
}

/** When a journal entry or review was edited, in local time: "28 Nov 2026, 14:05". */
export function editedLabel(ms: number): string {
  const d = new Date(ms)
  const time = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
  return t('date.dayTime', { day: dayLabel(localDay(ms)), time })
}

/** Played for, in minutes, from its hours and minutes fields: null when both are empty, undefined when one isn't a
 * whole number in range (hours from 0, minutes 0 to 59). */
export function durationOf(hours: number | null | undefined, minutes: number | null | undefined): number | null | undefined {
  const empty = (n: number | null | undefined) => n === null || n === undefined || Number.isNaN(n)
  if (empty(hours) && empty(minutes)) return null
  const h = empty(hours) ? 0 : hours!
  const m = empty(minutes) ? 0 : minutes!
  if (!Number.isInteger(h) || !Number.isInteger(m) || h < 0 || m < 0 || m > 59) return undefined
  return h * 60 + m
}

/** A journal entry's meta line: "28 Nov 2026 · 2 h 10 min · tired". The day written stands in for the day played. */
export function entryMeta(e: Pick<JournalEntry, 'playedAt' | 'writtenAt' | 'durationMinutes' | 'mood'>): string {
  const day = dayLabel(e.playedAt ?? localDay(e.writtenAt))
  return [day, e.durationMinutes === null ? null : hoursMinutes(e.durationMinutes), e.mood].filter((s) => s).join(' · ')
}

/** A game's score is in half stars, 1–10 (5 stars); null is no score. The most there is: */
export const SCORE_MAX = 10

/** The score a click on star `star` (0–4) picks, its left half being half a star; picking the score shown clears it. */
export function pickedScore(current: number | null, star: number, rightHalf: boolean): number | null {
  const picked = star * 2 + (rightHalf ? 2 : 1)
  return picked === current ? null : picked
}

/** The score after a key on the stars: arrows move half a star (below half a star is no score), Home is no score, End is
 * 5 stars; undefined for any other key. */
export function keyedScore(current: number | null, key: string): number | null | undefined {
  const now = current ?? 0
  const steps: Record<string, number> = { ArrowRight: now + 1, ArrowUp: now + 1, ArrowLeft: now - 1, ArrowDown: now - 1, Home: 0, End: SCORE_MAX }
  if (!(key in steps)) return undefined
  const next = Math.min(SCORE_MAX, Math.max(0, steps[key]))
  return next === 0 ? null : next
}

/** How star `star` (0–4) is filled at this score. */
export function starFill(score: number | null, star: number): 'full' | 'half' | 'empty' {
  const left = (score ?? 0) - star * 2
  return left >= 2 ? 'full' : left === 1 ? 'half' : 'empty'
}

/** A score in stars: "4.5" ("4,5" in Dutch), "5". */
export const starsText = (score: number) => (score % 2 ? oneDecimal(score / 2) : String(score / 2))

/** "Score 4.5 of 5", or "No score". */
export const scoreLabel = (score: number | null) => (score === null ? t('score.none') : t('score.named', { stars: starsText(score) }))

/** A score as a menu row: "4.5 stars", "1 star". */
export const starsLabel = (score: number) => t('score.stars', { n: score / 2, stars: starsText(score) })

/** The journal composer's meta line: "Today", "Today · 1 h 20 min" with the session a new entry takes. */
export const composerMeta = (sessionMinutes: number | null) =>
  [t('journal.today'), sessionMinutes === null ? null : hoursMinutes(sessionMinutes)].filter((s) => s).join(' · ')
