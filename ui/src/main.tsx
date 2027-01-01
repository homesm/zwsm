import {render} from 'preact';
import {useEffect, useState} from 'preact/hooks';
import {link, preferredNetwork, selectNetwork, useLive} from './api';
import {t} from './i18n';
import {Nodes} from './Nodes';
import {NodePage} from './NodePage';
import {Inclusion} from './Inclusion';
import {SmartStart} from './SmartStart';
import {Network} from './Network';
import {Networks, stateLabel} from './Networks';
import {Events} from './Events';
import './tokens.css';
import './style.css';

/** `#/networks`, or `#/net/<network>/<page>[/<node>]`. */
type Route = {page: string; net?: string; id?: number};

function readRoute(): Route {
  const parts = location.hash.replace(/^#\/?/, '').split('/').map(decodeURIComponent);
  if (parts[0] === 'net' && parts[1]) return {net: parts[1], page: parts[2] || 'nodes', id: parts[3] ? Number(parts[3]) : undefined};
  return {page: parts[0] === 'networks' ? 'networks' : ''};
}

function App() {
  const live = useLive();
  const [route, setRoute] = useState<Route>(readRoute());
  useEffect(() => {
    const f = () => setRoute(readRoute());
    addEventListener('hashchange', f);
    return () => removeEventListener('hashchange', f);
  }, []);
  // The address names the network; without one, the last one shown (or the networks page).
  useEffect(() => {
    if (route.net) { selectNetwork(route.net); return; }
    if (route.page === 'networks' || !live.listed) return;
    const id = preferredNetwork();
    location.replace(id ? `#/net/${encodeURIComponent(id)}/nodes` : '#/networks');
  }, [route.net, route.page, live.listed]);
  const [theme, setTheme] = useState(document.documentElement.dataset.theme || 'dark');
  const toggleTheme = () => {
    const next = theme === 'dark' ? 'light' : 'dark';
    document.documentElement.dataset.theme = next;
    try { localStorage.setItem('zwsm-theme', next); } catch { /* kept for this page */ }
    setTheme(next);
  };
  const nav: [string, string][] = [
    ['nodes', t('Nodes')],
    ['inclusion', t('Add or remove')],
    ['smartstart', t('SmartStart')],
    ['network', t('Controller')],
    ['events', t('Events')],
  ];
  const c = live.controller;
  const current = live.networks.find(n => n.id === live.network);
  const inNetwork = route.page !== 'networks' && !!route.net;
  const known = !live.listed || live.networks.some(n => n.id === route.net);
  return (
    <div class="shell">
      <aside class="side">
        <div class="brand">zwsm<small>{t('Z-Wave system manager')}</small></div>
        {live.networks.length > 0 && <div class="picker">
          <select aria-label={t('Network')} value={inNetwork ? live.network : ''} onChange={e => { location.hash = `#/net/${encodeURIComponent((e.target as HTMLSelectElement).value)}/${route.page && inNetwork ? route.page : 'nodes'}`; }}>
            {!inNetwork && <option value="">{t('Choose a network')}</option>}
            {live.networks.map(n => <option key={n.id} value={n.id}>{n.name}</option>)}
          </select>
        </div>}
        <nav>
          {inNetwork && nav.map(([page, label]) => (
            <a key={page} href={link(page)} class={route.page === page ? 'active' : ''}>{label}</a>
          ))}
          <a href="#/networks" class={route.page === 'networks' ? 'active' : ''}>{t('Networks')}</a>
        </nav>
        <div class="status">
          <span class={`dot ${live.connected && (!inNetwork || live.state === 'ready') ? 'ok' : 'wait'}`} />
          {!live.connected ? t('Connecting to zwsm…') : !inNetwork ? t('Connected') : live.state === 'ready' ? t('Controller ready') : stateLabel(live.state)}
          {inNetwork && current?.detail ? <div class="error small">{current.detail}</div> : null}
          {inNetwork && c.homeId ? <div class="muted">{t('Home ID')} 0x{(c.homeId as number).toString(16).padStart(8, '0')}</div> : null}
          <button class="link" onClick={toggleTheme}>{theme === 'dark' ? t('Light theme') : t('Dark theme')}</button>
        </div>
      </aside>
      <main class="work">
        {route.page === 'networks' ? <Networks live={live} /> :
          !route.net ? null :
          !known ? <section><p class="muted">{t('No network is called {id}.', {id: route.net})}</p><a href="#/networks">{t('Networks')}</a></section> :
          current?.state === 'stopped' ? <section><h1>{current.name}</h1><p class="muted">{t('This network is stopped.')}</p><a href="#/networks">{t('Start it on the networks page.')}</a></section> :
          route.page === 'nodes' && route.id !== undefined ? <NodePage id={route.id} live={live} /> :
          route.page === 'inclusion' ? <Inclusion live={live} /> :
          route.page === 'smartstart' ? <SmartStart key={live.network} /> :
          route.page === 'network' ? <Network live={live} /> :
          route.page === 'events' ? <Events live={live} /> : <Nodes live={live} />}
      </main>
    </div>
  );
}

const root = document.getElementById('app');
if (root) render(<App />, root);
