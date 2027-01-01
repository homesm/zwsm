import {useEffect, useState} from 'preact/hooks';
import {errorText, link, napi as api, npost as post, type Json, type Live, type Metadata, type Value} from './api';
import {formatDate, formatNumber, formatRelative, t} from './i18n';
import {batteryOf, hex4, nodeName, securityLabel, statusClass} from './Nodes';

function valueText(v: Value): string {
  const m = v.metadata;
  const x = v.value;
  if (x === undefined || x === null) return '—';
  if (m?.states && (typeof x === 'number' || typeof x === 'string') && m.states[String(x)] !== undefined) return m.states[String(x)];
  if (typeof x === 'boolean') return x ? t('On') : t('Off');
  if (typeof x === 'number') return `${formatNumber(x)}${m?.unit ? ` ${m.unit}` : ''}`;
  if (typeof x === 'object') {
    const o = x as Json;
    if (o.unit && 'value' in o) return `${o.value} ${o.unit}`;
    if (o.unit === 'unknown') return t('unknown');
    if (o.unit === 'default') return t('default');
    return JSON.stringify(x);
  }
  return String(x);
}

function ValueEditor({node, v}: {node: number; v: Value}) {
  const m = v.metadata as Metadata;
  const [draft, setDraft] = useState<string>('');
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState('');
  const write = async (value: unknown) => {
    setBusy(true); setNote('');
    try {
      const r = await post(`nodes/${node}/values`, {valueId: {commandClass: v.commandClass, endpoint: v.endpoint, property: v.property, propertyKey: v.propertyKey}, value});
      const s = r.result?.status;
      setNote(s === 'success' ? t('Confirmed') : s === 'working' ? t('Working…') : s === 'queued' ? t('Sent when the node wakes up') : s === 'fail' ? t('The node refused it') : t('Sent'));
    } catch (e) {
      setNote(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  if (m.type === 'boolean') {
    if (m.states && Object.keys(m.states).length) {
      return <span class="editor">{Object.entries(m.states).map(([k, l]) => (
        <button key={k} disabled={busy} onClick={() => write(k === '1' || k === 'true')}>{l}</button>
      ))}{note && <span class="note">{note}</span>}</span>;
    }
    return <span class="editor">
      <button disabled={busy} onClick={() => write(true)}>{t('On')}</button>
      <button disabled={busy} onClick={() => write(false)}>{t('Off')}</button>
      {note && <span class="note">{note}</span>}
    </span>;
  }
  if (m.type === 'number' && m.states && Object.keys(m.states).length) {
    return <span class="editor">
      <select disabled={busy} onChange={e => write(Number((e.target as HTMLSelectElement).value))} value={String(v.value ?? '')}>
        <option value="" disabled>{t('Choose…')}</option>
        {Object.entries(m.states).map(([k, l]) => <option key={k} value={k}>{l}</option>)}
      </select>{note && <span class="note">{note}</span>}
    </span>;
  }
  if (m.type === 'number') {
    return <span class="editor">
      <input type="number" min={m.min} max={m.max} step={m.steps ?? 'any'} placeholder={v.value !== undefined ? String(v.value) : ''}
        value={draft} onInput={e => setDraft((e.target as HTMLInputElement).value)} />
      <button disabled={busy || draft === ''} onClick={() => write(Number(draft))}>{t('Set')}</button>
      {m.min !== undefined && m.max !== undefined && <span class="muted">{m.min}–{m.max}{m.unit ? ` ${m.unit}` : ''}</span>}
      {note && <span class="note">{note}</span>}
    </span>;
  }
  if (m.type === 'color') {
    return <span class="editor">
      <input type="color" value={`#${typeof v.value === 'string' ? v.value : '000000'}`} onChange={e => write((e.target as HTMLInputElement).value.slice(1))} />
      {note && <span class="note">{note}</span>}
    </span>;
  }
  if (m.type === 'string') {
    return <span class="editor">
      <input type="text" value={draft} placeholder={typeof v.value === 'string' ? v.value : ''} onInput={e => setDraft((e.target as HTMLInputElement).value)} />
      <button disabled={busy} onClick={() => write(draft)}>{t('Set')}</button>
      {note && <span class="note">{note}</span>}
    </span>;
  }
  return null;
}

function ValuesTable({node, values}: {node: number; values: Value[]}) {
  const groups = new Map<string, Value[]>();
  for (const v of values) {
    if (!v.metadata) continue;
    const key = `${v.endpoint}|${v.commandClassName || v.commandClass}`;
    (groups.get(key) || groups.set(key, []).get(key)!).push(v);
  }
  const keys = [...groups.keys()].sort((a, b) => {
    const [ea, ca] = a.split('|'); const [eb, cb] = b.split('|');
    return Number(ea) - Number(eb) || ca.localeCompare(cb);
  });
  return <>{keys.map(key => {
    const [ep, cc] = key.split('|');
    const list = groups.get(key)!.sort((a, b) => String(a.metadata?.label ?? a.property).localeCompare(String(b.metadata?.label ?? b.property)));
    return (
      <div class="card" key={key}>
        <h3>{cc}{ep !== '0' ? <span class="muted"> · {t('endpoint {ep}', {ep})}</span> : null}</h3>
        <table class="values"><tbody>
          {list.map(v => (
            <tr key={`${v.property}|${v.propertyKey ?? ''}`}>
              <td class="label" title={v.metadata?.description || ''}>{v.metadata?.label || String(v.property)}{v.propertyKey !== undefined && v.propertyKey !== null && !v.metadata?.label ? ` (${v.propertyKey})` : ''}</td>
              <td class="value">{v.metadata?.readable !== false ? valueText(v) : ''}</td>
              <td>{v.metadata?.writeable ? <ValueEditor node={node} v={v} /> : null}</td>
              <td class="muted small">{v.lastUpdate ? formatRelative(v.lastUpdate) : ''}</td>
            </tr>
          ))}
        </tbody></table>
      </div>
    );
  })}</>;
}

function Associations({node, endpoints}: {node: number; endpoints: number[]}) {
  const [ep, setEp] = useState(0);
  const [groups, setGroups] = useState<Json | null>(null);
  const [error, setError] = useState('');
  const [target, setTarget] = useState('');
  const load = () => api(`nodes/${node}/associations?endpoint=${ep}`).then(r => setGroups(r.groups)).catch(e => setError(errorText(e)));
  useEffect(() => { void load(); }, [node, ep]);
  const change = async (group: number, nodeId: number, endpoint: number | undefined, remove: boolean) => {
    setError('');
    try {
      const r = await post(`nodes/${node}/associations`, {endpoint: ep, group, remove, targets: [{nodeId, endpoint}]});
      setGroups(r.groups);
    } catch (e) { setError(errorText(e)); }
  };
  if (!groups) return <p class="muted">{error || t('Loading…')}</p>;
  const ids = Object.keys(groups);
  return <div class="card">
    {endpoints.length > 1 && <label>{t('Endpoint')} <select value={ep} onChange={e => setEp(Number((e.target as HTMLSelectElement).value))}>{endpoints.map(e => <option key={e} value={e}>{e}</option>)}</select></label>}
    {ids.length === 0 ? <p class="muted">{t('The node has no association groups.')}</p> : (
      <table class="values"><thead><tr><th>{t('Group')}</th><th>{t('Name')}</th><th>{t('Members')}</th><th /></tr></thead><tbody>
        {ids.map(g => {
          const grp = groups[g];
          return <tr key={g}>
            <td>{g}{grp.lifeline ? <span class="badge">{t('Lifeline')}</span> : null}</td>
            <td>{grp.label || ''}<div class="muted small">{t('up to {count}', {count: grp.max_nodes})}</div></td>
            <td>{(grp.members as [number, number | null][]).map(([n, e]) => (
              <span class="chip" key={`${n}.${e}`}>{e != null ? `${n}.${e}` : n}<button class="link" title={t('Remove')} onClick={() => change(Number(g), n, e ?? undefined, true)}>×</button></span>
            ))}</td>
            <td><input class="narrow" placeholder={t('node[.endpoint]')} value={target} onInput={e => setTarget((e.target as HTMLInputElement).value)} />
              <button onClick={() => { const [n, e] = target.split('.').map(Number); if (n) void change(Number(g), n, Number.isNaN(e) ? undefined : e, false); }}>{t('Add')}</button></td>
          </tr>;
        })}
      </tbody></table>
    )}
    {error && <p class="error">{error}</p>}
  </div>;
}

export function NodePage({id, live}: {id: number; live: Live}) {
  const n = live.nodes.get(id);
  const [tab, setTab] = useState('values');
  const [note, setNote] = useState('');
  const [name, setName] = useState('');
  const [loc, setLoc] = useState('');
  useEffect(() => { setName(n?.name || ''); setLoc(n?.location || ''); }, [id, n?.name, n?.location]);
  if (!n) return <section><p class="muted">{t('Node {id} is not in the network.', {id})}</p><a href={link('nodes')}>{t('Back to the nodes')}</a></section>;
  const act = async (action: string, confirmText?: string) => {
    if (confirmText && !confirm(confirmText)) return;
    setNote(t('Working…'));
    try {
      const r = action === 'remove' ? await api(`nodes/${id}`, {method: 'DELETE'}) : await post(`nodes/${id}/actions/${action}`, {});
      setNote(action === 'ping' ? (r.alive ? t('The node answered.') : t('The node did not answer.')) : t('Done.'));
      if (action === 'remove') location.hash = link('nodes');
    } catch (e) { setNote(errorText(e)); }
  };
  const saveNames = async () => {
    try { await post(`nodes/${id}/name`, {name, location: loc}); setNote(t('Saved.')); } catch (e) { setNote(errorText(e)); }
  };
  const values = n.values || [];
  const configValues = values.filter(v => v.commandClass === 0x70);
  const otherValues = values.filter(v => v.commandClass !== 0x70);
  const endpoints = Array.isArray(n.endpoints) ? n.endpoints.map((e: Json) => e.index as number) : [0];
  const battery = batteryOf(n);
  return (
    <section>
      <a href={link('nodes')} class="back">← {t('Nodes')}</a>
      <h1>{nodeName(n)} <span class="muted">#{n.id}</span></h1>
      <div class="facts">
        <span><span class={`dot ${statusClass(n.status)}`} />{t(n.status)}</span>
        <span>{n.deviceClass?.label}</span>
        <span>{t('Security')}: {securityLabel(n.highestSecurityClass)}</span>
        {battery !== undefined && <span>{t('Battery')}: {battery} %</span>}
        <span>{t('Interview')}: {n.ready ? t('done') : n.interviewStage}</span>
        {n.lastSeen && <span>{t('Last seen')}: {formatRelative(n.lastSeen)}</span>}
      </div>
      <div class="actions">
        <button onClick={() => act('ping')}>{t('Ping')}</button>
        <button onClick={() => act('refresh')}>{t('Read values')}</button>
        <button onClick={() => act('reinterview', t('Interview the node again? It keeps its network and security.'))}>{t('Interview again')}</button>
        <button onClick={() => act('routes')}>{t('Rebuild routes')}</button>
        {n.status === 'Dead' && <>
          <button class="danger" onClick={() => act('remove', t('Remove the failed node {id} from the network?', {id}))}>{t('Remove failed node')}</button>
          <button onClick={() => act('replace', t('Replace node {id}? Include the new device next.', {id}))}>{t('Replace failed node')}</button>
        </>}
        {note && <span class="note">{note}</span>}
      </div>
      <div class="tabs">
        {[['values', t('Values')], ['config', t('Configuration')], ['associations', t('Associations')], ['info', t('Information')]].map(([k, l]) => (
          <button key={k} class={tab === k ? 'active' : ''} onClick={() => setTab(k)}>{l}</button>
        ))}
      </div>
      {tab === 'values' && <ValuesTable node={id} values={otherValues} />}
      {tab === 'config' && (configValues.length ? <ValuesTable node={id} values={configValues} /> : <p class="muted">{t('The node describes no parameters. Parameters can be read and written by number through the API.')}</p>)}
      {tab === 'associations' && <Associations node={id} endpoints={endpoints} />}
      {tab === 'info' && <div class="card">
        <label>{t('Name')} <input value={name} onInput={e => setName((e.target as HTMLInputElement).value)} /></label>
        <label>{t('Location')} <input value={loc} onInput={e => setLoc((e.target as HTMLInputElement).value)} /></label>
        <button onClick={saveNames}>{t('Save')}</button>
        <table class="values"><tbody>
          <tr><td class="label">{t('Manufacturer / product')}</td><td>{hex4(n.manufacturerId)} / {hex4(n.productType)} / {hex4(n.productId)}</td></tr>
          <tr><td class="label">{t('Firmware')}</td><td>{(n.firmwareVersions || []).join(', ')}</td></tr>
          <tr><td class="label">{t('SDK')}</td><td>{n.sdkVersion || ''}</td></tr>
          <tr><td class="label">{t('Listening')}</td><td>{n.isListening ? t('yes') : n.isFrequentListening ? t('frequently (FLiRS)') : t('no, sleeps')}</td></tr>
          <tr><td class="label">{t('Routing')}</td><td>{n.isRouting ? t('yes') : t('no')}</td></tr>
          {n.wakeUpInterval != null && <tr><td class="label">{t('Wake-up interval')}</td><td>{n.wakeUpInterval} s</td></tr>}
          <tr><td class="label">{t('Security classes')}</td><td>{Object.entries(n.securityClasses || {}).filter(([, v]) => v).map(([k]) => securityLabel(k)).join(', ') || t('none')}</td></tr>
          {n.statistics && <tr><td class="label">{t('Link')}</td><td>{t('sent {tx}, received {rx}, dropped {dropped}', {tx: n.statistics.commandsTx, rx: n.statistics.commandsRx, dropped: n.statistics.commandsDroppedTx})}{n.statistics.rssi != null ? ` · RSSI ${n.statistics.rssi} dBm` : ''}{n.statistics.rtt != null ? ` · RTT ${Math.round(n.statistics.rtt)} ms` : ''}</td></tr>}
          {n.lastSeen && <tr><td class="label">{t('Last seen')}</td><td>{formatDate(n.lastSeen)}</td></tr>}
        </tbody></table>
        <h3>{t('Endpoints and command classes')}</h3>
        {(Array.isArray(n.endpoints) ? n.endpoints : []).map((e: Json) => (
          <p key={e.index}><b>{e.index === 0 ? t('Root') : t('Endpoint {ep}', {ep: e.index})}</b>: {(e.commandClasses as Json[]).map(c => `${c.name} v${c.version}${c.isSecure ? ' 🔒' : ''}`).join(', ')}</p>
        ))}
      </div>}
    </section>
  );
}
