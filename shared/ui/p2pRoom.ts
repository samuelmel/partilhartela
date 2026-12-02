import type { LocalShare, MediaSource, Member, RoomSnapshot, StreamItem } from './roomTypes';

// Modo P2P (contrato em docs/p2p.md): o servidor só faz a sinalização por WebSocket; quem transmite manda a
// tela direto para cada espectador por uma RTCPeerConnection própria. Este arquivo cuida do lado comum:
// sinalização, presença e o lado espectador. Quem transmite pluga um `P2pSender` (navegador ou Rust).

export type P2pIceServer = { urls: string[]; username?: string; credential?: string };

/** Campo `p2p` da resposta de `POST /rooms` e `POST /rooms/:code/token`. */
export type P2pConfig = {
  signalUrl: string;
  ticket: string;
  iceServers: P2pIceServer[];
  maxBitrate: number;
  maxViewers: number;
};

export type P2pPeer = {
  id: string;
  identity: string;
  name: string;
  avatarUrl?: string;
  sharing: boolean;
  hasAudio: boolean;
  audioMuted: boolean;
};

/** Lado que transmite: no navegador usa RTCPeerConnection; no app Windows repassa ao Rust. */
export interface P2pSender {
  /** Cria a conexão com o espectador e devolve o SDP da oferta, com a coleta de ICE já completa. */
  addViewer(peerId: string, iceServers: P2pIceServer[]): Promise<string>;
  acceptAnswer(peerId: string, sdp: string): Promise<void>;
  removeViewer(peerId: string): Promise<void> | void;
  /** Chamado ao sair da sala com a transmissão no ar (o app Windows para a captura aqui). */
  stop?(): Promise<void> | void;
}

/** O servidor disse que a sala não existe mais (404 ao renovar o convite). */
export class RoomGoneError extends Error {}

export type P2pConnectionState = 'connecting' | 'connected' | 'reconnecting' | 'closed';
export type P2pShareEvent = { kind: 'start' | 'stop'; identity: string };

const iceWaitMs = 3000;
const welcomeTimeoutMs = 10000;
const retryDelayMs = 2000;
const busyRetryMs = 30000;
const maxMediaRetries = 3;
// Rede que nunca fecha o ICE fica em "checking" por muito tempo antes de reportar falha.
const mediaConnectTimeoutMs = 20000;
const maxReconnectAttempts = 8;
// O ticket vale 15 min só para abrir o WebSocket: renova antes de reconectar depois disso.
const ticketRefreshAfterMs = 10 * 60 * 1000;

/** Espera o fim da coleta de candidatos (sem trickle ICE), no máximo `timeoutMs`. */
export function waitIceComplete(pc: RTCPeerConnection, timeoutMs = iceWaitMs): Promise<void> {
  if (pc.iceGatheringState === 'complete') return Promise.resolve();
  return new Promise((resolve) => {
    const finish = () => {
      window.clearTimeout(timer);
      pc.removeEventListener('icegatheringstatechange', onChange);
      resolve();
    };
    const onChange = () => {
      if (pc.iceGatheringState === 'complete') finish();
    };
    const timer = window.setTimeout(finish, timeoutMs);
    pc.addEventListener('icegatheringstatechange', onChange);
  });
}

let sourceCounter = 0;

/** Liga um MediaStream a um <video>/<audio>. */
export class StreamSource implements MediaSource {
  readonly key: string;
  private elements = new Set<HTMLMediaElement>();

  constructor(readonly stream: MediaStream, private readonly onPlayBlocked?: () => void) {
    sourceCounter += 1;
    this.key = `p2p-${sourceCounter}`;
  }

  attach(element: HTMLMediaElement): void {
    this.elements.add(element);
    if (element.srcObject !== this.stream) element.srcObject = this.stream;
    void element.play().catch((error: unknown) => {
      if (error instanceof DOMException && error.name === 'NotAllowedError') this.onPlayBlocked?.();
    });
  }

  detach(element: HTMLMediaElement): void {
    this.elements.delete(element);
    if (element.srcObject === this.stream) element.srcObject = null;
  }

  /** Tenta tocar de novo (depois de um gesto do usuário). Devolve se todos os elementos tocaram. */
  async resume(): Promise<boolean> {
    let ok = true;
    for (const element of this.elements) {
      try {
        await element.play();
      } catch {
        ok = false;
      }
    }
    return ok;
  }
}

/** Mensagem do ticket (só para exibir nome/avatar; quem valida é o servidor). */
function readTicket(ticket: string): { identity?: string; name?: string; avatarUrl?: string } {
  try {
    const payload = ticket.split('.')[0].replace(/-/g, '+').replace(/_/g, '/');
    const padded = payload + '='.repeat((4 - (payload.length % 4)) % 4);
    const bytes = Uint8Array.from(atob(padded), (char) => char.charCodeAt(0));
    const data = JSON.parse(new TextDecoder().decode(bytes)) as { identity?: unknown; name?: unknown; avatarUrl?: unknown };
    return {
      identity: typeof data.identity === 'string' ? data.identity : undefined,
      name: typeof data.name === 'string' ? data.name : undefined,
      avatarUrl: typeof data.avatarUrl === 'string' && data.avatarUrl.startsWith('https://cdn.discordapp.com/') ? data.avatarUrl : undefined
    };
  } catch {
    return {};
  }
}

type Link = {
  /** Conexão com quem transmite (este lado é o espectador). */
  pc?: RTCPeerConnection;
  video?: StreamSource;
  audio?: StreamSource;
  attempts: number;
  retryTimer?: number;
  connectTimer?: number;
  /** Esgotou as tentativas. */
  failed: boolean;
  busy: boolean;
};

type SignalData = { kind?: unknown; sdp?: unknown; role?: unknown };

export class P2pRoom {
  private config: P2pConfig;
  private configIssuedAt = Date.now();
  private readonly refreshConfig?: () => Promise<P2pConfig>;
  private ws?: WebSocket;
  private closed = false;
  private everWelcomed = false;
  private reconnectAttempts = 0;
  private reconnectTimer?: number;
  private welcomeTimer?: number;
  private lastError?: string;
  private forceRefresh = false;
  private first?: { resolve: () => void; reject: (error: Error) => void };

  private state: P2pConnectionState = 'connecting';
  private selfId?: string;
  readonly identity: string;
  readonly name: string;
  readonly avatarUrl?: string;
  private peers = new Map<string, P2pPeer>();
  private links = new Map<string, Link>();
  private rpgVersion: number | null = null;
  private audioBlocked = false;

  private sender?: P2pSender;
  private senderViewers = new Set<string>();
  private queue: Promise<void> = Promise.resolve();
  private local = { sharing: false, hasAudio: false, audioMuted: false, preview: undefined as MediaSource | undefined };

  private snapshot: RoomSnapshot;
  private listeners = new Set<() => void>();
  private shareListeners = new Set<(event: P2pShareEvent) => void>();
  private closeListeners = new Set<(reason: 'client' | 'lost', message?: string) => void>();

  constructor(options: { config: P2pConfig; identity: string; name: string; refreshConfig?: () => Promise<P2pConfig> }) {
    this.config = options.config;
    this.refreshConfig = options.refreshConfig;
    const fromTicket = readTicket(options.config.ticket);
    this.identity = fromTicket.identity ?? options.identity;
    this.name = fromTicket.name?.trim() || options.name.trim() || 'Visitante';
    this.avatarUrl = fromTicket.avatarUrl;
    this.snapshot = this.buildSnapshot();
  }

  get limits(): { maxBitrate: number; maxViewers: number } {
    return { maxBitrate: this.config.maxBitrate, maxViewers: this.config.maxViewers };
  }

  // ---------------------------------------------------------------- leitura (hooks)

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  getSnapshot(): RoomSnapshot {
    return this.snapshot;
  }

  getConnectionState(): P2pConnectionState {
    return this.state;
  }

  getRpgVersion(): number | null {
    return this.rpgVersion;
  }

  isAudioBlocked(): boolean {
    return this.audioBlocked;
  }

  /** Toca de novo o áudio que o navegador bloqueou. */
  async startAudio(): Promise<void> {
    let ok = true;
    for (const link of this.links.values()) {
      if (link.audio && !(await link.audio.resume())) ok = false;
    }
    this.audioBlocked = !ok;
    this.notify();
  }

  onShareEvent(listener: (event: P2pShareEvent) => void): () => void {
    this.shareListeners.add(listener);
    return () => {
      this.shareListeners.delete(listener);
    };
  }

  /** `reason` = 'client' quando a pessoa saiu; 'lost' quando a sinalização caiu de vez. */
  onClosed(listener: (reason: 'client' | 'lost', message?: string) => void): () => void {
    this.closeListeners.add(listener);
    return () => {
      this.closeListeners.delete(listener);
    };
  }

  // ---------------------------------------------------------------- conexão

  /** Abre o WebSocket e resolve no `welcome`. */
  connect(): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      this.first = { resolve, reject };
      this.open();
    });
  }

  private open(): void {
    const url = `${this.config.signalUrl}${this.config.signalUrl.includes('?') ? '&' : '?'}ticket=${encodeURIComponent(this.config.ticket)}`;
    let ws: WebSocket;
    try {
      ws = new WebSocket(url);
    } catch (error) {
      console.warn('[PartilharTela] Endereço de sinalização inválido:', error);
      this.socketClosed(undefined);
      return;
    }
    this.ws = ws;
    this.lastError = undefined;
    window.clearTimeout(this.welcomeTimer);
    this.welcomeTimer = window.setTimeout(() => {
      if (this.ws === ws && ws.readyState !== WebSocket.CLOSED) ws.close();
    }, welcomeTimeoutMs);
    ws.onmessage = (event) => {
      if (this.ws !== ws || typeof event.data !== 'string') return;
      let message: Record<string, unknown>;
      try {
        message = JSON.parse(event.data) as Record<string, unknown>;
      } catch {
        return;
      }
      this.handleMessage(message);
    };
    let opened = false;
    ws.onopen = () => {
      opened = true;
    };
    ws.onclose = () => {
      // Recusa do upgrade (ticket vencido, servidor reiniciado, sala sumiu) não abre: pede convite novo.
      if (!opened && this.ws === ws) this.forceRefresh = true;
      this.socketClosed(ws);
    };
    ws.onerror = () => {
      // O detalhe vem no onclose; aqui só evita erro não tratado.
    };
  }

  private socketClosed(ws: WebSocket | undefined): void {
    if (ws && this.ws !== ws) return;
    window.clearTimeout(this.welcomeTimer);
    if (this.closed) return;

    if (!this.everWelcomed) {
      const message = this.lastError ?? 'Não foi possível conectar à sala por conexão direta. Verifique sua internet e tente de novo.';
      this.first?.reject(new Error(message));
      this.first = undefined;
      this.finish('lost', message);
      return;
    }

    if (this.reconnectAttempts >= maxReconnectAttempts) {
      this.finish('lost', this.lastError ?? 'A conexão com a sala caiu.');
      return;
    }
    this.state = 'reconnecting';
    this.notify();
    const delay = Math.min(15000, 1000 * 2 ** this.reconnectAttempts);
    this.reconnectAttempts += 1;
    this.reconnectTimer = window.setTimeout(() => void this.reopen(), delay);
  }

  private async reopen(): Promise<void> {
    if (this.closed) return;
    if (this.refreshConfig && (this.forceRefresh || Date.now() - this.configIssuedAt > ticketRefreshAfterMs)) {
      try {
        this.config = await this.refreshConfig();
        this.configIssuedAt = Date.now();
        this.forceRefresh = false;
      } catch (error) {
        if (error instanceof RoomGoneError) {
          this.finish('lost', error.message);
          return;
        }
        console.warn('[PartilharTela] Não foi possível renovar o convite da sala P2P:', error);
      }
    }
    if (!this.closed) this.open();
  }

  /** Sai da sala: avisa os pares, fecha as conexões e o WebSocket. */
  async disconnect(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    window.clearTimeout(this.reconnectTimer);
    window.clearTimeout(this.welcomeTimer);
    for (const id of this.links.keys()) this.signal(id, { kind: 'close', role: 'viewer' });
    for (const id of this.senderViewers) this.signal(id, { kind: 'close', role: 'sender' });
    const sender = this.sender;
    const viewers = [...this.senderViewers];
    this.senderViewers.clear();
    this.sender = undefined;
    this.local = { sharing: false, hasAudio: false, audioMuted: false, preview: undefined };
    for (const id of [...this.links.keys()]) this.closeLink(id, false);
    if (sender) {
      for (const id of viewers) await this.safely(() => sender.removeViewer(id));
      await this.safely(() => sender.stop?.());
    }
    this.finish('client');
    const ws = this.ws;
    this.ws = undefined;
    if (ws && ws.readyState <= WebSocket.OPEN) ws.close(1000);
  }

  private finish(reason: 'client' | 'lost', message?: string): void {
    this.closed = true;
    this.state = 'closed';
    window.clearTimeout(this.reconnectTimer);
    for (const id of [...this.links.keys()]) this.closeLink(id, false);
    this.notify();
    for (const listener of this.closeListeners) listener(reason, message);
  }

  private async safely(action: () => unknown): Promise<void> {
    try {
      await action();
    } catch (error) {
      console.warn('[PartilharTela] Falha ao encerrar uma conexão P2P:', error);
    }
  }

  // ---------------------------------------------------------------- mensagens

  private send(message: Record<string, unknown>): void {
    const ws = this.ws;
    if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(message));
  }

  private signal(to: string, data: Record<string, unknown>): void {
    this.send({ type: 'signal', to, data });
  }

  private handleMessage(message: Record<string, unknown>): void {
    switch (message.type) {
      case 'welcome':
        this.handleWelcome(message);
        break;
      case 'peer-joined': {
        const peer = parsePeer(message.peer);
        if (!peer) break;
        this.peers.set(peer.id, peer);
        if (peer.sharing) {
          this.emitShare('start', peer.identity);
          this.requestFrom(peer.id, true);
        }
        this.notify();
        break;
      }
      case 'peer-left': {
        const id = typeof message.id === 'string' ? message.id : '';
        const peer = this.peers.get(id);
        this.peers.delete(id);
        this.closeLink(id, false);
        this.dropViewer(id);
        if (peer?.sharing) this.emitShare('stop', peer.identity);
        this.notify();
        break;
      }
      case 'peer-state':
        this.handlePeerState(message);
        break;
      case 'signal':
        if (typeof message.from === 'string' && message.data && typeof message.data === 'object') {
          this.handleSignal(message.from, message.data as SignalData);
        }
        break;
      case 'rpg': {
        this.rpgVersion = readRpg(message.rpg);
        this.notify();
        break;
      }
      case 'error':
        if (typeof message.message === 'string') {
          this.lastError = message.message;
          console.warn('[PartilharTela] Erro da sinalização P2P:', message.message);
        }
        break;
      default:
        break;
    }
  }

  private handleWelcome(message: Record<string, unknown>): void {
    if (typeof message.self !== 'string' || !Array.isArray(message.peers)) return;
    window.clearTimeout(this.welcomeTimer);
    const reconnected = this.everWelcomed;
    this.everWelcomed = true;
    this.reconnectAttempts = 0;
    this.selfId = message.self;

    // Com outro peerId, os pares fecharam o que tinham conosco: recomeça do zero.
    for (const id of [...this.links.keys()]) this.closeLink(id, false);
    const viewers = [...this.senderViewers];
    this.senderViewers.clear();
    const sender = this.sender;
    if (reconnected && sender) {
      for (const id of viewers) this.enqueue(async () => this.safely(() => sender.removeViewer(id)));
    }

    this.peers = new Map();
    for (const raw of message.peers) {
      const peer = parsePeer(raw);
      if (peer) this.peers.set(peer.id, peer);
    }
    this.rpgVersion = readRpg(message.rpg);
    this.state = 'connected';
    this.publishState();
    for (const peer of this.peers.values()) {
      if (peer.sharing) this.requestFrom(peer.id, true);
    }
    this.notify();
    this.first?.resolve();
    this.first = undefined;
  }

  private handlePeerState(message: Record<string, unknown>): void {
    const id = typeof message.id === 'string' ? message.id : '';
    const peer = this.peers.get(id);
    if (!peer) return;
    const sharing = message.sharing === true;
    const wasSharing = peer.sharing;
    peer.sharing = sharing;
    peer.hasAudio = message.hasAudio === true;
    peer.audioMuted = message.audioMuted === true;
    if (sharing && !wasSharing) {
      this.emitShare('start', peer.identity);
      this.requestFrom(id, true);
    } else if (!sharing && wasSharing) {
      this.emitShare('stop', peer.identity);
      this.closeLink(id, true);
    }
    this.notify();
  }

  private handleSignal(from: string, data: SignalData): void {
    switch (data.kind) {
      case 'request':
        this.enqueue(() => this.handleRequest(from));
        break;
      case 'offer':
        if (typeof data.sdp === 'string') void this.handleOffer(from, data.sdp);
        break;
      case 'answer':
        if (typeof data.sdp === 'string') {
          const sdp = data.sdp;
          this.enqueue(() => this.handleAnswer(from, sdp));
        }
        break;
      case 'busy': {
        const link = this.links.get(from);
        if (link) {
          window.clearTimeout(link.connectTimer);
          window.clearTimeout(link.retryTimer);
          link.busy = true;
          // Cheia agora: tenta de novo mais tarde, quando alguém pode ter saído.
          link.retryTimer = window.setTimeout(() => this.requestFrom(from, true), busyRetryMs);
          this.notify();
        }
        break;
      }
      case 'close':
        // `role` diz qual lado do par está fechando; sem ele, fecha os dois.
        if (data.role !== 'viewer') this.closeLink(from, true);
        if (data.role !== 'sender') this.dropViewer(from);
        break;
      default:
        break;
    }
  }

  // ---------------------------------------------------------------- lado espectador

  /** Pede a transmissão de `id`. Com `reset`, zera as tentativas. */
  private requestFrom(id: string, reset: boolean): void {
    const peer = this.peers.get(id);
    if (!peer?.sharing || id === this.selfId || this.closed) return;
    const link = this.links.get(id) ?? { attempts: 0, failed: false, busy: false };
    this.links.set(id, link);
    if (reset) link.attempts = 0;
    link.failed = false;
    link.busy = false;
    this.resetLinkMedia(link);
    window.clearTimeout(link.retryTimer);
    window.clearTimeout(link.connectTimer);
    link.connectTimer = window.setTimeout(() => this.linkFailed(id), mediaConnectTimeoutMs);
    this.signal(id, { kind: 'request' });
    this.notify();
  }

  private resetLinkMedia(link: Link): void {
    if (link.pc) {
      link.pc.onconnectionstatechange = null;
      link.pc.oniceconnectionstatechange = null;
      link.pc.ontrack = null;
      link.pc.close();
    }
    link.pc = undefined;
    link.video = undefined;
    link.audio = undefined;
  }

  private async handleOffer(from: string, sdp: string): Promise<void> {
    const link = this.links.get(from);
    if (!link || link.busy) return;
    this.resetLinkMedia(link);
    const pc = new RTCPeerConnection({ iceServers: this.config.iceServers });
    link.pc = pc;
    pc.ontrack = (event) => {
      if (link.pc !== pc) return;
      const source = new StreamSource(new MediaStream([event.track]), () => {
        this.audioBlocked = true;
        this.notify();
      });
      if (event.track.kind === 'video') link.video = source;
      else link.audio = source;
      this.notify();
    };
    pc.onconnectionstatechange = () => {
      if (link.pc !== pc) return;
      if (pc.connectionState === 'connected') {
        window.clearTimeout(link.connectTimer);
        link.attempts = 0;
        link.failed = false;
        this.notify();
      } else if (pc.connectionState === 'failed') {
        this.linkFailed(from);
      }
    };
    pc.oniceconnectionstatechange = () => {
      if (link.pc === pc && pc.iceConnectionState === 'failed') this.linkFailed(from);
    };
    try {
      await pc.setRemoteDescription({ type: 'offer', sdp });
      await pc.setLocalDescription(await pc.createAnswer());
      await waitIceComplete(pc);
      if (link.pc !== pc || this.closed) return;
      this.signal(from, { kind: 'answer', sdp: pc.localDescription?.sdp ?? '' });
    } catch (error) {
      console.warn('[PartilharTela] Falha ao responder a oferta P2P:', error);
      if (link.pc === pc) this.linkFailed(from);
    }
  }

  private linkFailed(id: string): void {
    const link = this.links.get(id);
    if (!link || this.closed) return;
    window.clearTimeout(link.connectTimer);
    window.clearTimeout(link.retryTimer);
    this.resetLinkMedia(link);
    if (link.attempts < maxMediaRetries && this.peers.get(id)?.sharing) {
      link.attempts += 1;
      link.retryTimer = window.setTimeout(() => this.requestFrom(id, false), retryDelayMs);
    } else {
      link.failed = true;
    }
    this.notify();
  }

  private closeLink(id: string, tellPeer: boolean): void {
    const link = this.links.get(id);
    if (!link) return;
    window.clearTimeout(link.retryTimer);
    window.clearTimeout(link.connectTimer);
    this.resetLinkMedia(link);
    this.links.delete(id);
    if (tellPeer) this.signal(id, { kind: 'close', role: 'viewer' });
    this.notify();
  }

  // ---------------------------------------------------------------- lado transmissor

  private enqueue(task: () => Promise<void>): void {
    this.queue = this.queue.then(task, task);
  }

  private async handleRequest(from: string): Promise<void> {
    const sender = this.sender;
    if (!sender || !this.local.sharing || !this.peers.has(from)) {
      if (this.peers.has(from)) this.signal(from, { kind: 'close', role: 'sender' });
      return;
    }
    // Nova tentativa do mesmo espectador: descarta a conexão anterior.
    if (this.senderViewers.delete(from)) await this.safely(() => sender.removeViewer(from));
    if (this.senderViewers.size >= this.config.maxViewers) {
      this.signal(from, { kind: 'busy' });
      return;
    }
    this.senderViewers.add(from);
    try {
      const sdp = await sender.addViewer(from, this.config.iceServers);
      if (!this.senderViewers.has(from) || this.sender !== sender) {
        await this.safely(() => sender.removeViewer(from));
        return;
      }
      this.signal(from, { kind: 'offer', sdp });
    } catch (error) {
      console.warn('[PartilharTela] Não foi possível preparar a conexão P2P com um espectador:', error);
      this.senderViewers.delete(from);
      await this.safely(() => sender.removeViewer(from));
      this.signal(from, { kind: 'close', role: 'sender' });
    }
  }

  private async handleAnswer(from: string, sdp: string): Promise<void> {
    const sender = this.sender;
    if (!sender || !this.senderViewers.has(from)) return;
    try {
      await sender.acceptAnswer(from, sdp);
    } catch (error) {
      console.warn('[PartilharTela] Resposta P2P recusada:', error);
      this.senderViewers.delete(from);
      await this.safely(() => sender.removeViewer(from));
      this.signal(from, { kind: 'close', role: 'sender' });
    }
  }

  /** Esquece um espectador (fechou, caiu ou saiu da sala). */
  dropViewer(peerId: string): void {
    const sender = this.sender;
    if (!sender || !this.senderViewers.has(peerId)) return;
    this.senderViewers.delete(peerId);
    this.enqueue(async () => this.safely(() => sender.removeViewer(peerId)));
  }

  /** Começa a transmitir: os espectadores pedem a tela ao ver `sharing: true`. */
  beginShare(sender: P2pSender, info: { hasAudio: boolean; preview?: MediaSource }): void {
    this.sender = sender;
    this.local = { sharing: true, hasAudio: info.hasAudio, audioMuted: false, preview: info.preview };
    this.emitShare('start', this.identity);
    this.publishState();
    this.notify();
  }

  /** Para de transmitir: fecha cada espectador e avisa a sala. Quem chama para a captura. */
  async endShare(): Promise<void> {
    const sender = this.sender;
    if (!sender) return;
    this.sender = undefined;
    const viewers = [...this.senderViewers];
    this.senderViewers.clear();
    for (const id of viewers) this.signal(id, { kind: 'close', role: 'sender' });
    this.local = { sharing: false, hasAudio: false, audioMuted: false, preview: undefined };
    this.emitShare('stop', this.identity);
    this.publishState();
    this.notify();
    await new Promise<void>((resolve) => {
      this.enqueue(async () => {
        for (const id of viewers) await this.safely(() => sender.removeViewer(id));
        resolve();
      });
    });
  }

  /** Registra o estado do som (quem chama muta a fonte de verdade: a track ou o Rust). */
  setAudioMuted(muted: boolean): void {
    if (!this.local.sharing) return;
    this.local.audioMuted = muted;
    this.publishState();
    this.notify();
  }

  private publishState(): void {
    this.send({ type: 'state', sharing: this.local.sharing, hasAudio: this.local.hasAudio, audioMuted: this.local.audioMuted });
  }

  // ---------------------------------------------------------------- estado derivado

  private emitShare(kind: 'start' | 'stop', identity: string): void {
    for (const listener of this.shareListeners) listener({ kind, identity });
  }

  private notify(): void {
    this.snapshot = this.buildSnapshot();
    for (const listener of [...this.listeners]) listener();
  }

  private buildSnapshot(): RoomSnapshot {
    const streams: StreamItem[] = [];
    const audio: Record<string, MediaSource> = {};
    const issues: string[] = [];
    const members: Member[] = [
      { identity: this.identity, name: this.name, avatarUrl: this.avatarUrl, isLocal: true, sharing: this.local.sharing }
    ];

    for (const peer of this.peers.values()) {
      const name = peer.name.trim() || 'Visitante';
      const existing = members.find((member) => member.identity === peer.identity);
      if (existing) existing.sharing ||= peer.sharing;
      else members.push({ identity: peer.identity, name, avatarUrl: peer.avatarUrl, isLocal: false, sharing: peer.sharing });

      const link = this.links.get(peer.id);
      if (!peer.sharing || !link) continue;
      if (link.video) streams.push({ id: peer.id, identity: peer.identity, name, avatarUrl: peer.avatarUrl, track: link.video });
      if (link.audio) audio[peer.identity] = link.audio;
      if (link.busy) issues.push(`${name} já está com o máximo de ${this.config.maxViewers} espectadores. Tente de novo daqui a pouco.`);
      else if (link.failed) issues.push(`Não foi possível receber a tela de ${name} por conexão direta. A rede de um dos dois bloqueia P2P.`);
    }

    const local: LocalShare = {
      video: this.local.preview,
      hasAudio: this.local.hasAudio,
      audioMuted: this.local.audioMuted
    };
    return { streams, audio, members, local, issues };
  }
}

function parsePeer(raw: unknown): P2pPeer | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const data = raw as Record<string, unknown>;
  if (typeof data.id !== 'string' || typeof data.identity !== 'string') return undefined;
  const avatarUrl = typeof data.avatarUrl === 'string' && data.avatarUrl.startsWith('https://cdn.discordapp.com/') ? data.avatarUrl : undefined;
  return {
    id: data.id,
    identity: data.identity,
    name: typeof data.name === 'string' ? data.name : '',
    avatarUrl,
    sharing: data.sharing === true,
    hasAudio: data.hasAudio === true,
    audioMuted: data.audioMuted === true
  };
}

function readRpg(raw: unknown): number | null {
  if (!raw || typeof raw !== 'object') return null;
  const version = (raw as { version?: unknown }).version;
  return typeof version === 'number' ? version : null;
}
