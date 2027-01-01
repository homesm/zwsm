import {useEffect, useState} from 'preact/hooks';
import {errorText, napi as api, npost as post, type Json} from './api';
import {t} from './i18n';

/** A DSK from a SmartStart QR code's text (90…) or as typed (five-digit groups). */
export function dskFrom(text: string): string | null {
  const s = text.trim();
  if (/^\d{5}(-\d{5}){7}$/.test(s)) return s;
  // QR: "90" lead-in, version, checksum (5), requested keys (3), then the DSK as 40 digits.
  if (/^90\d{50,}$/.test(s)) {
    const digits = s.slice(12, 52);
    return digits.match(/.{5}/g)!.join('-');
  }
  return null;
}

export function SmartStart() {
  const [entries, setEntries] = useState<Json[]>([]);
  const [text, setText] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState('');
  const load = () => api('provisioning').then(r => setEntries(r.entries)).catch(e => setError(errorText(e)));
  useEffect(() => { void load(); }, []);
  const add = async () => {
    setError('');
    const dsk = dskFrom(text);
    if (!dsk) { setError(t('Enter the DSK (eight groups of five digits) or the text of the SmartStart QR code.')); return; }
    try {
      const r = await post('provisioning', {dsk, securityClasses: ['s2_access_control', 's2_authenticated', 's2_unauthenticated', 's0_legacy'], name: name || null});
      setEntries(r.entries); setText(''); setName('');
    } catch (e) { setError(errorText(e)); }
  };
  const remove = async (dsk: string) => {
    try { await api(`provisioning?dsk=${encodeURIComponent(dsk)}`, {method: 'DELETE'}); await load(); } catch (e) { setError(errorText(e)); }
  };
  return (
    <section>
      <h1>{t('SmartStart')}</h1>
      <p>{t('Devices on this list join the network by themselves when they are powered: no button to press.')}</p>
      <div class="card">
        <label>{t('DSK or QR code text')} <input class="wide" value={text} onInput={e => setText((e.target as HTMLInputElement).value)} placeholder="12345-12345-…" /></label>
        <label>{t('Name (optional)')} <input value={name} onInput={e => setName((e.target as HTMLInputElement).value)} /></label>
        <button class="primary" onClick={add}>{t('Add to the list')}</button>
        {error && <p class="error">{error}</p>}
      </div>
      <table class="list"><thead><tr><th>{t('DSK')}</th><th>{t('Name')}</th><th>{t('Node')}</th><th>{t('Active')}</th><th /></tr></thead><tbody>
        {entries.map(e => <tr key={e.dsk}>
          <td class="mono">{e.dsk}</td><td>{e.name || ''}</td><td>{e.nodeId ?? t('not yet included')}</td><td>{e.active ? t('yes') : t('no')}</td>
          <td><button class="link" onClick={() => remove(e.dsk)}>{t('Remove')}</button></td>
        </tr>)}
      </tbody></table>
    </section>
  );
}
