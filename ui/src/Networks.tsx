import {useEffect, useState} from 'preact/hooks';
import {api, errorText, post, type Json, type Live} from './api';
import {t, tn} from './i18n';

export const REGIONS: [string, string][] = [
  ['', 'Keep the controller’s'], ['eu', 'Europe'], ['us', 'USA'], ['anz', 'Australia/New Zealand'], ['hk', 'Hong Kong'],
  ['in', 'India'], ['il', 'Israel'], ['ru', 'Russia'], ['cn', 'China'], ['jp', 'Japan'], ['kr', 'Korea'],
  ['eu_lr', 'Europe (Long Range)'], ['us_lr', 'USA (Long Range)'],
];

export function stateLabel(state: string) {
  switch (state) {
    case 'ready': return t('Ready');
    case 'connecting': return t('Connecting');
    case 'initializing': return t('Starting');
    case 'failed': return t('Failed');
    case 'stopped': return t('Stopped');
    default: return state;
  }
}

export function stateClass(state: string) {
  return state === 'ready' ? 'ok' : state === 'failed' ? 'bad' : 'wait';
}

type Form = {name: string; port: string; rfRegion: string; softReset: boolean; mqtt: boolean; mqttBaseTopic: string};

function NetworkForm({initial, existing, onDone}: {initial: Form; existing?: string; onDone: () => void}) {
  const [f, setF] = useState<Form>(initial);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const set = (k: keyof Form, v: string | boolean) => setF({...f, [k]: v});
  const save = async () => {
    setError('');
    if (!f.port.trim()) { setError(t('Enter the controller’s address or serial port.')); return; }
    setBusy(true);
    try {
      const body = {...f, enabled: true};
      if (existing) await api(`networks/${encodeURIComponent(existing)}`, {method: 'PUT', body: JSON.stringify(body)});
      else await post('networks', body);
      onDone();
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  return <div class="card">
    <h3>{existing ? t('Change the network') : t('Add a network')}</h3>
    <label>{t('Name')}<br /><input class="wide" value={f.name} placeholder={t('Home, Barn, Office…')} onInput={e => set('name', (e.target as HTMLInputElement).value)} /></label>
    <label>{t('Controller')}<br /><input class="wide mono" value={f.port} placeholder="tcp://192.168.1.20:6638 · /dev/ttyUSB0 · COM3" onInput={e => set('port', (e.target as HTMLInputElement).value)} /></label>
    <p class="muted small">{t('A network controller such as an SLZB device by its address (tcp://host:port), or a USB stick by its serial port. Each network needs its own controller.')}</p>
    <label>{t('RF region')}<br />
      <select value={f.rfRegion} onChange={e => set('rfRegion', (e.target as HTMLSelectElement).value)}>
        {REGIONS.map(([code, name]) => <option key={code} value={code}>{t(name)}</option>)}
      </select>
    </label>
    <label class="check"><input type="checkbox" checked={f.softReset} onChange={e => set('softReset', (e.target as HTMLInputElement).checked)} />{t('Restart the controller when the network starts (turn off for old sticks that do not come back)')}</label>
    <label class="check"><input type="checkbox" checked={f.mqtt} onChange={e => set('mqtt', (e.target as HTMLInputElement).checked)} />{t('Publish over MQTT (when MQTT is on)')}</label>
    {f.mqtt && <label>{t('MQTT base topic')}<br /><input class="wide mono" value={f.mqttBaseTopic} placeholder={t('empty: zwsm/<network>; zwave keeps zwave-js-ui’s topics')} onInput={e => set('mqttBaseTopic', (e.target as HTMLInputElement).value)} /></label>}
    <button class="primary" disabled={busy} onClick={save}>{existing ? t('Save and restart') : t('Add and start')}</button>
    <button onClick={onDone}>{t('Cancel')}</button>
    {error && <p class="error">{error}</p>}
  </div>;
}

const blank: Form = {name: '', port: '', rfRegion: '', softReset: true, mqtt: true, mqttBaseTopic: ''};

type Report = {controllers: Json[]; others: Json[]; usb: string; network: string};

const hex = (n: number) => `0x${n.toString(16).padStart(8, '0')}`;

/** What a search says about one controller. */
function foundText(f: Json): string {
  const i = f.identity;
  if (i) {
    const nodes = tn(i.nodes, '{count} device', '{count} devices');
    return `${t('Home ID')} ${hex(i.homeId)} · ${nodes} · ${i.libraryType} ${i.libraryVersion}`;
  }
  switch (f.status) {
    case 'reported': return t('Its device reports a Z-Wave radio here{chip}.', {chip: f.chip ? ` (${f.chip})` : ''});
    case 'unknown': return f.connection === 'network' ? t('May be a Z-Wave controller; not checked.') : t('Not checked.');
    case 'busy': return t('In use by another program{detail}.', {detail: f.detail ? `: ${f.detail}` : ''});
    case 'configured': return '';
    default: return f.detail || '';
  }
}

/** Z-Wave controllers that are not configured yet: on USB ports (asked who they are) and on the
 *  network (as SLZB and SMHUB devices report their radios). */
function Search({live, onAdd}: {live: Live; onAdd: (f: Form) => void}) {
  const [report, setReport] = useState<Report | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [checking, setChecking] = useState('');
  const run = async () => {
    setBusy(true); setError('');
    try { setReport(await post('search', {})); } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  // With no network yet, the search runs by itself.
  useEffect(() => { if (live.listed && live.networks.length === 0 && !report && !busy) run(); }, [live.listed]);
  const check = async (f: Json) => {
    if (!confirm(t('Checking connects to {port}. A program that uses it now loses its connection. Check it?', {port: f.port}))) return;
    setChecking(f.port); setError('');
    try {
      const r: Report = await post('search', {address: f.port});
      const answer = r.controllers[0] || r.others[0];
      if (answer && report) {
        setReport({...report, controllers: report.controllers.map(c => c.port === f.port ? {...c, ...answer, name: c.name} : c)});
      }
    } catch (e) { setError(errorText(e)); } finally { setChecking(''); }
  };
  const move = async (f: Json) => {
    const n = live.networks.find(x => x.id === f.network);
    if (!n || !confirm(t('Move the network {name} to {port}?', {name: n.name, port: f.port}))) return;
    try {
      await api(`networks/${encodeURIComponent(n.id)}`, {method: 'PUT', body: JSON.stringify({name: n.name, port: f.port, rfRegion: n.rfRegion || '', softReset: n.softReset, enabled: true})});
      run();
    } catch (e) { setError(errorText(e)); }
  };
  const fresh = (report?.controllers || []).filter(f => !f.network || f.moved);
  const known = (report?.controllers || []).filter(f => f.network && !f.moved);
  return <div class="card">
    <h3>{t('Controllers found')}</h3>
    {!report && !busy && <p class="muted">{t('zwsm looks at USB ports and at SLZB and SMHUB devices on the network.')}</p>}
    {busy && <p class="muted">{t('Looking for Z-Wave controllers…')}</p>}
    {report && !busy && fresh.length === 0 && <p class="muted">{t('No Z-Wave controller that is not set up yet. A controller on the network that does not announce itself is added by its address.')}</p>}
    {fresh.length > 0 && <table class="list"><tbody>{fresh.map(f => <tr key={f.port}>
      <td><b>{f.name}</b><div class="mono small">{f.port}</div></td>
      <td class="small">{f.moved
        ? t('The controller of the network {network}, now at another port.', {network: live.networks.find(n => n.id === f.network)?.name || f.network})
        : foundText(f)}</td>
      <td class="nowrap">
        {f.moved
          ? <button class="primary" onClick={() => move(f)}>{t('Move it here')}</button>
          : f.status !== 'busy' && <button class="primary" onClick={() => onAdd({...blank, port: f.port})}>{t('Add')}</button>}
        {f.connection === 'network' && !f.identity && f.status !== 'busy' &&
          <button disabled={checking === f.port} onClick={() => check(f)}>{checking === f.port ? t('Checking…') : t('Check')}</button>}
      </td>
    </tr>)}</tbody></table>}
    {known.length > 0 && <p class="muted small">{tn(known.length, 'Also found: {count} controller of a network set up here.', 'Also found: {count} controllers of networks set up here.')}</p>}
    {report && report.others.length > 0 && <p class="muted small">{tn(report.others.length, '{count} other serial port is not a Z-Wave controller.', '{count} other serial ports are not Z-Wave controllers.')}</p>}
    {report && (report.usb === 'unavailable' || report.network === 'unavailable') && <p class="muted small">{
      report.usb === 'unavailable' ? t('USB ports could not be listed here.') : t('The network could not be searched from here.')}</p>}
    {error && <p class="error">{error}</p>}
    <button disabled={busy} onClick={run}>{report ? t('Search again') : t('Search')}</button>
  </div>;
}

export function Networks({live}: {live: Live}) {
  const [editing, setEditing] = useState<string | null>(null);
  const [prefill, setPrefill] = useState<Form>(blank);
  const [note, setNote] = useState('');
  const act = async (id: string, action: string) => {
    setNote('');
    try { await post(`networks/${encodeURIComponent(id)}/actions/${action}`, {}); } catch (e) { setNote(errorText(e)); }
  };
  const remove = async (n: Json) => {
    if (!confirm(t('Remove the network {name}? Its controller keeps its devices; zwsm stops running it.', {name: n.name}))) return;
    const forget = confirm(t('Also delete what zwsm stored for it: its nodes, SmartStart list and network keys? Without the keys its secure devices cannot be used again from zwsm. Cancel keeps them, so that adding it again with the same id takes them back.'));
    try { await api(`networks/${encodeURIComponent(n.id)}?forget=${forget}`, {method: 'DELETE'}); } catch (e) { setNote(errorText(e)); }
  };
  const formOf = (n: Json): Form => ({
    name: n.name, port: n.port, rfRegion: n.rfRegion || '', softReset: n.softReset, mqtt: n.mqtt,
    mqttBaseTopic: n.mqttBaseTopic === `zwsm/${n.id}` ? '' : n.mqttBaseTopic,
  });
  return (
    <section>
      <h1>{t('Networks')}</h1>
      <p class="muted">{t('Each Z-Wave network runs on its own controller, with its own devices and keys: one per building, for example.')}</p>
      {live.networks.length > 0 && <table class="list">
        <thead><tr><th>{t('Name')}</th><th>{t('Controller')}</th><th>{t('State')}</th><th>{t('Home ID')}</th><th>{t('Nodes')}</th><th>MQTT</th><th></th></tr></thead>
        <tbody>{live.networks.map(n => <tr key={n.id}>
          <td><a href={`#/net/${encodeURIComponent(n.id)}/nodes`}>{n.name}</a><div class="muted small mono">{n.id}</div></td>
          <td class="mono small">{n.port}</td>
          <td class="nowrap"><span class={`dot ${stateClass(n.state)}`} />{stateLabel(n.state)}{n.detail && <div class="error small wrap">{n.detail}</div>}</td>
          <td class="mono">{n.homeId != null ? `0x${(n.homeId as number).toString(16).padStart(8, '0')}` : ''}</td>
          <td>{n.state === 'stopped' ? '' : n.nodes}</td>
          <td class="mono small">{n.mqtt ? n.mqttBaseTopic : '—'}</td>
          <td>
            {n.enabled ? <button onClick={() => act(n.id, 'stop')}>{t('Stop')}</button> : <button onClick={() => act(n.id, 'start')}>{t('Start')}</button>}
            {n.enabled && <button onClick={() => act(n.id, 'restart')}>{t('Restart')}</button>}
            <button onClick={() => setEditing(n.id)}>{t('Change')}</button>
            <button class="danger" onClick={() => remove(n)}>{t('Remove')}</button>
          </td>
        </tr>)}</tbody>
      </table>}
      {note && <p class="error">{note}</p>}
      {editing === null ? <div class="actions"><button class="primary" onClick={() => { setPrefill(blank); setEditing(''); }}>{t('Add a network')}</button></div> : (
        <NetworkForm
          key={`${editing}|${prefill.port}`}
          existing={editing || undefined}
          initial={editing ? formOf(live.networks.find(n => n.id === editing) || {}) : prefill}
          onDone={() => setEditing(null)} />
      )}
      <Search live={live} onAdd={f => { setPrefill(f); setEditing(''); }} />
    </section>
  );
}
