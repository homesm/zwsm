import {useState} from 'preact/hooks';
import {errorText, npost as post, type Live} from './api';
import {t} from './i18n';
import {securityLabel} from './Nodes';

const STRATEGIES: [string, string, string][] = [
  ['default', 'Default', 'S2 when the device supports it, else S0 when it supports it, else without security.'],
  ['security_s2', 'S2 only', 'Fails when the device does not take S2.'],
  ['security_s0', 'S0 (legacy)', 'Only for old devices that need security and have no S2.'],
  ['insecure', 'Without security', 'For devices that work best without encryption.'],
];

function Grant({live}: {live: Live}) {
  const inc = live.inclusion;
  const [chosen, setChosen] = useState<string[] | null>(null);
  const [error, setError] = useState('');
  if (!inc || inc.state !== 'grant_security_classes') return null;
  const requested: string[] = inc.requested || [];
  const picked = chosen ?? requested;
  const toggle = (c: string) => setChosen(picked.includes(c) ? picked.filter(x => x !== c) : [...picked, c]);
  const classes: Record<string, string> = {
    S2_AccessControl: 's2_access_control', S2_Authenticated: 's2_authenticated', S2_Unauthenticated: 's2_unauthenticated', S0_Legacy: 's0_legacy',
  };
  const send = async (grant: boolean) => {
    try {
      await post('inclusion/grant', {securityClasses: grant ? picked.map(c => classes[c]) : [], clientSideAuth: false});
      setChosen(null);
    } catch (e) { setError(errorText(e)); }
  };
  return <div class="card attention">
    <h3>{t('Node {id} asks for these security classes', {id: inc.node_id})}</h3>
    {requested.map(c => <label key={c} class="check"><input type="checkbox" checked={picked.includes(c)} onChange={() => toggle(c)} />{securityLabel(c)}</label>)}
    <p class="muted">{t('Grant every class the device asks for unless you know it should have less.')}</p>
    <button class="primary" onClick={() => send(true)}>{t('Grant')}</button> <button onClick={() => send(false)}>{t('Cancel the secure inclusion')}</button>
    {error && <p class="error">{error}</p>}
  </div>;
}

function Pin({live}: {live: Live}) {
  const inc = live.inclusion;
  const [pin, setPin] = useState('');
  const [error, setError] = useState('');
  if (!inc || inc.state !== 'validate_dsk') return null;
  const send = async () => {
    try { await post('inclusion/dsk', {pin}); setPin(''); } catch (e) { setError(errorText(e)); }
  };
  return <div class="card attention">
    <h3>{t('Enter the PIN of node {id}', {id: inc.node_id})}</h3>
    <p>{t('The first five digits of the DSK printed on the device or its box (often underlined).')}</p>
    <p class="mono"><input class="pin" maxLength={5} inputMode="numeric" value={pin} onInput={e => setPin((e.target as HTMLInputElement).value.replace(/\D/g, ''))} />-{inc.dsk}</p>
    <button class="primary" disabled={pin.length !== 5} onClick={send}>{t('Confirm')}</button>
    {error && <p class="error">{error}</p>}
  </div>;
}

export function Inclusion({live}: {live: Live}) {
  const [strategy, setStrategy] = useState('default');
  const [note, setNote] = useState('');
  const run = async (action: string) => {
    setNote('');
    try { await post('inclusion', {action, strategy, seconds: 120}); } catch (e) { setNote(errorText(e)); }
  };
  const inc = live.inclusion;
  const state: string = inc?.state || '';
  const including = ['started', 'node_found', 'grant_security_classes', 'validate_dsk'].includes(state);
  const excluding = state === 'exclusion_started';
  return (
    <section>
      <h1>{t('Add or remove devices')}</h1>
      <div class="card">
        <h3>{t('Add a device')}</h3>
        {STRATEGIES.map(([k, l, d]) => (
          <label key={k} class="radio"><input type="radio" name="strategy" checked={strategy === k} onChange={() => setStrategy(k)} />
            <b>{t(l)}</b> <span class="muted">{t(d)}</span></label>
        ))}
        <p>{t('Start, then put the device into inclusion mode (its manual says how: often a button pressed three times).')}</p>
        {including ? <button onClick={() => run('stop')}>{t('Stop adding')}</button> : <button class="primary" disabled={excluding} onClick={() => run('start')}>{t('Start adding')}</button>}
      </div>
      <Grant live={live} />
      <Pin live={live} />
      <div class="card">
        <h3>{t('Remove a device')}</h3>
        <p>{t('Start, then put the device into exclusion mode. Any Z-Wave controller can remove a device from any network this way.')}</p>
        {excluding ? <button onClick={() => run('stop_exclusion')}>{t('Stop removing')}</button> : <button disabled={including} onClick={() => run('start_exclusion')}>{t('Start removing')}</button>}
      </div>
      <div class="card">
        <h3>{t('Progress')}</h3>
        <p>{
          state === 'started' ? t('Waiting for a device…') :
          state === 'node_found' ? t('A device was found; adding it…') :
          state === 'node_added' ? t('Node {id} was added{security}.', {id: inc!.node_id, security: inc!.security ? ` (${securityLabel(inc!.security)})` : ''}) :
          state === 'bootstrap_failed' ? t('Node {id} was added without security: {reason}', {id: inc!.node_id, reason: inc!.reason}) :
          state === 'failed' ? t('Adding failed: {reason}', {reason: inc!.reason}) :
          state === 'exclusion_started' ? t('Waiting for a device to remove…') :
          state === 'node_excluded' ? t('Node {id} was removed.', {id: inc!.node_id}) :
          state === 'exclusion_failed' ? t('Removing failed.') :
          state === 'stopped' || state === 'exclusion_stopped' ? t('Stopped.') :
          t('Nothing is running.')
        }</p>
        {note && <p class="error">{note}</p>}
      </div>
    </section>
  );
}
