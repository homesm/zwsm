import {link, type Live, type Node, type Value} from './api';
import {formatRelative, t} from './i18n';

export function nodeName(n: Node) {
  return n.name || (n.id === 1 ? t('Controller') : t('Node {id}', {id: n.id}));
}

export function batteryOf(n: Node): number | undefined {
  const v = n.values?.find((x: Value) => x.commandClass === 0x80 && x.property === 'level' && x.endpoint === 0);
  return typeof v?.value === 'number' ? v.value : undefined;
}

export function securityLabel(s?: string | null) {
  switch (s) {
    case 'S2_AccessControl': return t('S2 Access Control');
    case 'S2_Authenticated': return t('S2 Authenticated');
    case 'S2_Unauthenticated': return t('S2 Unauthenticated');
    case 'S0_Legacy': return t('S0');
    case 'None': return t('None');
    default: return '—';
  }
}

export function statusClass(status: string) {
  return status === 'Alive' || status === 'Awake' ? 'ok' : status === 'Dead' ? 'bad' : 'wait';
}

export function Nodes({live}: {live: Live}) {
  const nodes = [...live.nodes.values()].sort((a, b) => a.id - b.id);
  return (
    <section>
      <h1>{t('Nodes')}</h1>
      {nodes.length === 0 ? <p class="muted">{live.connected ? t('No nodes yet. Add one under Add or remove.') : t('Connecting…')}</p> : (
        <table class="list">
          <thead><tr>
            <th>{t('ID')}</th><th>{t('Name')}</th><th>{t('Location')}</th><th>{t('Device')}</th>
            <th>{t('Status')}</th><th>{t('Security')}</th><th>{t('Battery')}</th><th>{t('Interview')}</th><th>{t('Last seen')}</th>
          </tr></thead>
          <tbody>
            {nodes.map(n => {
              const battery = batteryOf(n);
              return (
                <tr key={n.id} onClick={() => { location.hash = link('nodes', n.id); }} class="clickable">
                  <td>{n.id}</td>
                  <td><a href={link('nodes', n.id)}>{nodeName(n)}</a></td>
                  <td>{n.location || ''}</td>
                  <td>{n.deviceClass?.label || ''}{n.manufacturerId != null ? <span class="muted"> · {hex4(n.manufacturerId)}-{hex4(n.productType)}-{hex4(n.productId)}</span> : null}</td>
                  <td><span class={`dot ${statusClass(n.status)}`} />{t(n.status)}</td>
                  <td>{securityLabel(n.highestSecurityClass)}</td>
                  <td>{battery !== undefined ? `${battery} %` : ''}</td>
                  <td>{n.ready ? t('Done') : n.interviewing ? t('Running ({stage})', {stage: n.interviewStage}) : n.failedInterview ? t('Failed') : n.interviewStage}</td>
                  <td>{n.lastSeen ? formatRelative(n.lastSeen) : ''}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </section>
  );
}

export function hex4(v: unknown) {
  return typeof v === 'number' ? '0x' + v.toString(16).padStart(4, '0') : '?';
}
