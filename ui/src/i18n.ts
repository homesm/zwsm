// UI text and locale formatting. English is the source language and ships with the UI:
// every string is written in English at its call site, so English needs no catalog.
// Other languages are optional packs installed on this zwsm.and loaded only when
// selected; a pack maps the English source text to its translation.
//
// Pack text is untrusted display data. It is rendered as text (never markup), every
// value is checked to be a string or plural set within size limits, and placeholders
// that do not exist in the English source are left unexpanded.

export type Plural = Partial<Record<Intl.LDMLPluralRule, string>> & {other: string};
export type Pack = {locale: string; name: string; messages: Record<string, string | Plural>};
export type Language = {locale: string; name: string; installed: boolean; machine_translated?: boolean};

const PACK_BYTES = 512 * 1024, TEXT_CHARS = 2048;
const intlLocale: Record<string, string> = {en: 'en', de: 'de', fr: 'fr', nl: 'nl', it: 'it', es: 'es', pt: 'pt', 'zh-Hans': 'zh-Hans-CN'};

let locale = 'en', messages: Pack['messages'] = {};
let plural = new Intl.PluralRules('en'), number = new Intl.NumberFormat('en');
const dates = new Map<string, Intl.DateTimeFormat>();
let relative: Intl.RelativeTimeFormat | undefined;

export function currentLocale() { return locale; }
export function intl() { return intlLocale[locale] || 'en'; }

/** Translate English source text; `{name}` placeholders take `values`. */
export function t(text: string, values?: Record<string, string | number>): string {
  const translated = messages[text];
  return fill(typeof translated === 'string' ? translated : text, text, values);
}
/** Plural-aware translation: the key is the English `other` form. */
export function tn(count: number, one: string, other: string, values?: Record<string, string | number>): string {
  const all = {count, ...values}, translated = messages[other];
  if (translated && typeof translated === 'object') return fill(translated[plural.select(count)] ?? translated.other, other, all);
  return fill(count === 1 ? one : other, other, all);
}
function fill(text: string, source: string, values?: Record<string, string | number>) {
  if (!values) return text;
  return text.replace(/\{([a-z_]+)\}/g, (match, name: string) => {
    if (!(name in values) || !source.includes(match)) return match;
    const value = values[name];
    return typeof value === 'number' ? number.format(value) : value;
  });
}

export function formatNumber(value: number, options?: Intl.NumberFormatOptions) {
  return options ? new Intl.NumberFormat(intl(), options).format(value) : number.format(value);
}
type DateStyle = 'datetime' | 'time' | 'date';
export function formatDate(value: string | number | Date, style: DateStyle = 'datetime') {
  const date = value instanceof Date ? value : new Date(value);
  if (Number.isNaN(date.getTime())) return String(value);
  let format = dates.get(style);
  if (!format) {
    format = new Intl.DateTimeFormat(intl(), style === 'time' ? {timeStyle: 'medium'} : style === 'date' ? {dateStyle: 'medium'} : {dateStyle: 'medium', timeStyle: 'medium'});
    dates.set(style, format);
  }
  return format.format(date);
}

/** How long ago (or ahead) a time is, such as "3 minutes ago", in the selected language. */
export function formatRelative(value: string | number | Date, now = Date.now()) {
  const date = value instanceof Date ? value : new Date(value);
  if (Number.isNaN(date.getTime())) return String(value);
  const format = relative ??= new Intl.RelativeTimeFormat(intl(), {numeric: 'auto'});
  let amount = Math.round((date.getTime() - now) / 1000);
  const units: [Intl.RelativeTimeFormatUnit, number][] = [['second', 60], ['minute', 60], ['hour', 24]];
  for (const [unit, size] of units) {
    if (Math.abs(amount) < size) return format.format(amount, unit);
    amount = Math.round(amount / size);
  }
  return format.format(amount, 'day');
}

/** Validate an untrusted pack before it can replace any text. */
export function validPack(value: unknown, expected: string): value is Pack {
  if (!value || typeof value !== 'object') return false;
  const pack = value as Pack;
  if (pack.locale !== expected || typeof pack.name !== 'string' || pack.name.length > 64 || !pack.messages || typeof pack.messages !== 'object') return false;
  const ok = (text: unknown) => typeof text === 'string' && text.length <= TEXT_CHARS;
  return Object.entries(pack.messages).every(([key, text]) => key.length <= TEXT_CHARS && (ok(text) ||
    !!text && typeof text === 'object' && ok((text as Plural).other) && Object.entries(text).every(([form, value]) => ['zero', 'one', 'two', 'few', 'many', 'other'].includes(form) && ok(value))));
}

function apply(next: string, pack: Pack['messages']) {
  locale = next; messages = pack; dates.clear(); relative = undefined;
  plural = new Intl.PluralRules(intl()); number = new Intl.NumberFormat(intl());
  document.documentElement.lang = intl();
}

/** Load an installed pack from the gateway; English needs no request. */
export async function loadLanguage(next: string): Promise<void> {
  if (next === 'en') { apply('en', {}); return; }
  const response = await fetch(`/languages/${encodeURIComponent(next)}.json`, {credentials: 'same-origin'});
  if (!response.ok) throw Error(t('The {language} language pack is not installed on this zwsm.', {language: next}));
  const text = await response.text();
  if (text.length > PACK_BYTES) throw Error(t('The language pack is larger than the browser accepts.'));
  const pack: unknown = JSON.parse(text);
  if (!validPack(pack, next)) throw Error(t('The language pack is invalid. English remains selected.'));
  apply(next, pack.messages);
}

const PREFERENCE = 'zwsm-language';
export function savedLanguage(): string | null {
  try { return localStorage.getItem(PREFERENCE); } catch { return null; }
}
export function saveLanguage(next: string) {
  try { localStorage.setItem(PREFERENCE, next); } catch { /* the choice still applies to this page */ }
}
/** Follow the browser's languages again, also on this browser's sign-in page. */
export function forgetLanguage() {
  try { localStorage.removeItem(PREFERENCE); } catch { /* nothing was kept */ }
}
/** First browser language with an installed pack, else English. */
export function preferredLanguage(installed: string[]): string {
  const saved = savedLanguage();
  if (saved && (saved === 'en' || installed.includes(saved))) return saved;
  for (const wanted of navigator.languages || [navigator.language]) {
    const tag = wanted.toLowerCase();
    const match = tag.startsWith('zh') && !/-(hant|tw|hk|mo)/.test(tag) ? 'zh-Hans' : tag.split('-')[0];
    if (match === 'en') return 'en';
    if (installed.includes(match)) return match;
  }
  return 'en';
}
