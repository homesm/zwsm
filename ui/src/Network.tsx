import {useState} from 'preact/hooks';
import {errorText, napi as api, npost as post, type Json, type Live} from './api';
import {t} from './i18n';
import {hex4} from './Nodes';

const REGIONS: Record<number, string> = {
  0: 'Europe', 1: 'USA', 2: 'Australia/New Zealand', 3: 'Hong Kong', 5: 'India', 6: 'Israel', 7: 'Russia', 8: 'China',
  9: 'USA (Long Range)', 11: 'Europe (Long Range)', 32: 'Japan', 33: 'Korea',
};

export function Network({live}: {live: Live}) {
  const c = live.controller as Json;
  const [note, setNote] = useState('');
  const [map, setMap] = useState<Json | null>(null);
  const rebuild = async () => {
    if (!confirm(t('Rebuild the routes of every listening node? This takes a minute or more and adds traffic.'))) return;
    try { await post('rebuild-routes', {}); setNote(t('Rebuilding routes; the events page shows the progress.')); } catch (e) { setNote(errorText(e)); }
  };
  const loadMap = async () => {
    try { setMap((await api('map')).neighbors); } catch (e) { setNote(errorText(e)); }
  };
  const rows: [string, unknown][] = [
    [t('Home ID'), c.homeId != null ? `0x${(c.homeId as number).toString(16).padStart(8, '0')}` : ''],
    [t('Controller node'), c.ownNodeId],
    [t('Chip'), c.chip],
    [t('Library'), `${c.libraryVersion ?? ''}`],
    [t('Protocol'), c.protocolVersion],
    [t('Firmware'), c.firmwareVersion],
    [t('Manufacturer / product'), `${hex4(c.manufacturerId)} / ${hex4(c.productType)} / ${hex4(c.productId)}`],
    [t('Role'), [c.isPrimary ? t('primary') : t('secondary'), c.isSuc ? 'SUC' : '', c.isSis ? 'SIS' : ''].filter(Boolean).join(', ')],
    [t('RF region'), c.rfRegion != null ? REGIONS[c.rfRegion] || c.rfRegion : ''],
    [t('Power level'), c.powerlevel != null ? `${c.powerlevel} dBm` : ''],
    [t('Long Range'), c.supportsLongRange ? t('supported{channel}', {channel: c.lrChannel != null ? `, channel ${c.lrChannel}` : ''}) : t('no')],
    [t('Max payload'), c.maxPayload != null ? `${c.maxPayload} B${c.maxPayloadLr ? ` (LR ${c.maxPayloadLr} B)` : ''}` : ''],
  ];
  return (
    <section>
      <h1>{t('Controller')}</h1>
      <div class="card"><table class="values"><tbody>{rows.map(([k, v]) => <tr key={k}><td class="label">{k}</td><td>{String(v ?? '')}</td></tr>)}</tbody></table></div>
      <div class="actions">
        <button onClick={rebuild}>{t('Rebuild routes')}</button>
        <button onClick={loadMap}>{t('Show neighbours')}</button>
        {note && <span class="note">{note}</span>}
      </div>
      {map && <div class="card"><h3>{t('Neighbours')}</h3>
        <table class="values"><tbody>{Object.entries(map).map(([n, nb]) => <tr key={n}><td class="label">{t('Node {id}', {id: n})}</td><td>{(nb as number[]).join(', ') || '—'}</td></tr>)}</tbody></table>
      </div>}
    </section>
  );
}
