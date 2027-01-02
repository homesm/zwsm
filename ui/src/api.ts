// The zwsm API (/api/v1) and the live state the event WebSocket keeps current: the list of
// networks always, and the selected network's controller and nodes.
import {useEffect, useState} from 'preact/hooks';
import {t} from './i18n';

export type Json = Record<string, any>;

export type ValueId = {commandClass: number; endpoint: number; property: string | number; propertyKey?: string | number};
export type Metadata = {
  type: string; readable: boolean; writeable: boolean; label?: string; description?: string;
  min?: number; max?: number; steps?: number; unit?: string; states?: Record<string, string>;
  default?: unknown; valueChangeOptions?: string[]; ccSpecific?: Json; isAdvanced?: boolean;
};
export type Value = ValueId & {commandClassName: string; value: unknown; metadata?: Metadata; lastUpdate?: number};
export type Node = Json & {
  id: number; name?: string | null; location?: string | null; status: string; ready: boolean;
  interviewStage: string; values?: Value[]; endpoints?: Json[] | number; highestSecurityClass?: string | null;
};

export class ApiError extends Error {
  constructor(public status: number, message: string) { super(message); }
}

export async function api(path: string, options: RequestInit = {}): Promise<any> {
  const response = await fetch(`/api/v1/${path}`, {...options, headers: {'Content-Type': 'application/json', ...options.headers}});
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new ApiError(response.status, body.error || response.statusText || String(response.status));
  return body;
}

export const post = (path: string, body: unknown) => api(path, {method: 'POST', body: JSON.stringify(body)});

const enc = encodeURIComponent;
/** A call about the selected network (`/api/v1/networks/<id>/<path>`). */
export const napi = (path: string, options: RequestInit = {}) => api(`networks/${enc(live.network)}/${path}`, options);
export const npost = (path: string, body: unknown) => napi(path, {method: 'POST', body: JSON.stringify(body)});
/** A link to a page of the selected network. */
export const link = (page: string, id?: number) => `#/net/${enc(live.network)}/${page}${id != null ? `/${id}` : ''}`;

export function sameValue(a: ValueId, b: ValueId) {
  return a.commandClass === b.commandClass && a.endpoint === b.endpoint && a.property === b.property &&
    (a.propertyKey ?? null) === (b.propertyKey ?? null);
}

export type LiveEvent = {at: number; event: Json};
export type Live = {
  connected: boolean; state: string; controller: Json; nodes: Map<number, Node>;
  events: LiveEvent[]; inclusion: Json | null;
  /** Every configured network with its state; `listed` once the server has sent them. */
  networks: Json[]; listed: boolean;
  /** The selected network's id ('' for none). */
  network: string;
};

const MAX_EVENTS = 200;
const NETWORK_PREFERENCE = 'zwsm-network';
let live: Live = {
  connected: false, state: 'connecting', controller: {}, nodes: new Map(), events: [], inclusion: null,
  networks: [], listed: false, network: '',
};
const listeners = new Set<() => void>();
const notify = () => { live = {...live}; listeners.forEach(f => f()); };

function nodeOf(id: number): Node {
  let n = live.nodes.get(id);
  if (!n) { n = {id, status: 'Unknown', ready: false, interviewStage: 'None', values: []}; live.nodes.set(id, n); }
  return n;
}

function setValue(n: Node, id: ValueId, change: Partial<Value>) {
  const values = n.values || (n.values = []);
  const i = values.findIndex(v => sameValue(v, id));
  if (i >= 0) values[i] = {...values[i], ...change};
  else values.push({...id, commandClassName: '', value: undefined, ...change} as Value);
}

async function refreshNode(id: number) {
  try {
    const n = await napi(`nodes/${id}`);
    live.nodes.set(id, n);
    notify();
  } catch { /* the node went away */ }
}

function apply(e: Json) {
  switch (e.event) {
    case 'controllerState': live.state = e.state; break;
    case 'valueUpdated': setValue(nodeOf(e.nodeId), e.valueId, {value: e.newValue, lastUpdate: Date.now()}); break;
    case 'valueNotification': setValue(nodeOf(e.nodeId), e.valueId, {value: e.value, lastUpdate: Date.now()}); break;
    case 'metadataUpdated': setValue(nodeOf(e.nodeId), e.valueId, {metadata: e.metadata}); break;
    case 'valueRemoved': {
      const n = nodeOf(e.nodeId);
      n.values = (n.values || []).filter(v => !sameValue(v, e.valueId));
      break;
    }
    case 'nodeStatus': nodeOf(e.nodeId).status = e.status.charAt(0).toUpperCase() + e.status.slice(1); break;
    case 'nodeRemoved': live.nodes.delete(e.nodeId); break;
    case 'nodeAdded': case 'nodeReady': case 'interviewCompleted': case 'interviewStage': case 'interviewFailed':
    case 'nodeCacheChanged':
      void refreshNode(e.nodeId);
      break;
    case 'inclusion': live.inclusion = e.state; break;
  }
  live.events = [{at: Date.now(), event: e}, ...live.events].slice(0, MAX_EVENTS);
}

let socket: WebSocket | null = null;
let retry = 1000;
let timer: ReturnType<typeof setTimeout> | undefined;
function connect() {
  const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
  const query = live.network ? `?network=${enc(live.network)}` : '';
  const ws = new WebSocket(`${scheme}://${location.host}/api/v1/events${query}`);
  socket = ws;
  ws.onopen = () => { retry = 1000; live.connected = true; notify(); };
  ws.onclose = () => {
    if (socket !== ws) return;
    live.connected = false; notify();
    timer = setTimeout(connect, retry);
    retry = Math.min(retry * 2, 30000);
  };
  ws.onmessage = m => {
    let msg: Json;
    try { msg = JSON.parse(m.data); } catch { return; }
    if (msg.type === 'networks') {
      live.networks = msg.networks; live.listed = true;
      const mine = live.networks.find(n => n.id === live.network);
      if (mine && mine.state === 'stopped') { live.state = 'stopped'; live.nodes = new Map(); }
    } else if (msg.network !== live.network) {
      return;
    } else if (msg.type === 'snapshot') {
      live.state = msg.state; live.controller = msg.controller; live.inclusion = msg.inclusion ?? null;
      live.nodes = new Map((msg.nodes as Node[]).map(n => [n.id, n]));
    } else if (msg.type === 'event') {
      apply(msg.event);
    }
    notify();
  };
}

/** Shows another network: its state comes with a new event connection. */
export function selectNetwork(id: string) {
  if (id === live.network && socket) return;
  live.network = id;
  live.state = 'connecting'; live.controller = {}; live.nodes = new Map(); live.events = []; live.inclusion = null;
  try { localStorage.setItem(NETWORK_PREFERENCE, id); } catch { /* kept for this page */ }
  if (timer) clearTimeout(timer);
  const old = socket;
  socket = null;
  old?.close();
  connect();
  notify();
}

/** The network to show when the address names none: the last one shown, else the first. */
export function preferredNetwork(): string {
  let kept = '';
  try { kept = localStorage.getItem(NETWORK_PREFERENCE) || ''; } catch { /* none kept */ }
  return live.networks.some(n => n.id === kept) ? kept : (live.networks[0]?.id ?? '');
}

export function useLive(): Live {
  const [, render] = useState(0);
  useEffect(() => {
    const f = () => render(x => x + 1);
    listeners.add(f);
    if (!socket) connect();
    return () => { listeners.delete(f); };
  }, []);
  return live;
}

export function errorText(e: unknown) {
  return e instanceof Error ? e.message : t('Something went wrong.');
}
