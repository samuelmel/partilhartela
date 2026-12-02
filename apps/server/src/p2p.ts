import type { FastifyInstance } from 'fastify';
import websocket from '@fastify/websocket';
import { AccessToken } from 'livekit-server-sdk';
import { createHmac, randomBytes, randomUUID, timingSafeEqual } from 'node:crypto';
import type { WebSocket } from 'ws';

// Modo P2P de reserva (contrato em docs/p2p.md): o servidor só escolhe o modo e sinaliza por WebSocket.

export type MediaMode = 'livekit' | 'p2p';
type ConfiguredMode = 'auto' | MediaMode;

const configuredMode: ConfiguredMode = (() => {
  const value = (process.env.MEDIA_MODE ?? 'auto').trim().toLowerCase();
  return value === 'livekit' || value === 'p2p' ? value : 'auto';
})();

const QUOTA_CACHE_MS = 60_000;
const QUOTA_TIMEOUT_MS = 5_000;
const TICKET_TTL_MS = 15 * 60 * 1000;
const MAX_PEERS_PER_ROOM = 24;
const MAX_MESSAGE_BYTES = 64 * 1024;
const MAX_MESSAGES_PER_SECOND = 50;
const PING_INTERVAL_MS = 25_000;

export const p2pLimits = { maxBitrate: 2_500_000, maxViewers: 8 } as const;
const iceServers = [{ urls: ['stun:stun.l.google.com:19302', 'stun:stun.cloudflare.com:3478'] }];

// Sem P2P_TICKET_SECRET o segredo muda a cada reinício: os tickets antigos deixam de valer (duram só 15 min).
const ticketSecret = process.env.P2P_TICKET_SECRET || randomBytes(32).toString('hex');

export interface P2pDeps {
  livekitUrl: string;
  apiKey: string;
  apiSecret: string;
  publicBaseUrl: string;
  /** Sala existe (e não expirou)? */
  roomExists: (code: string) => boolean;
  /** Versão atual do RPG da sala, ou null. */
  getRpg: (code: string) => { version: number } | null;
}

let deps: P2pDeps | undefined;

function requireDeps(): P2pDeps {
  if (!deps) throw new Error('[PartilharTela] p2p.ts usado antes de configureP2p().');
  return deps;
}

export function configureP2p(value: P2pDeps): void {
  deps = value;
}

// ---------- Escolha do modo ----------

const roomModes = new Map<string, MediaMode>();
let quotaCache: { at: number; exhausted: boolean } | undefined;

/** `true` = o LiveKit respondeu 429 (cota esgotada). Erro de rede não conta como esgotado. */
async function livekitQuotaExhausted(ignoreCache: boolean): Promise<boolean> {
  const now = Date.now();
  if (!ignoreCache && quotaCache && now - quotaCache.at < QUOTA_CACHE_MS) return quotaCache.exhausted;
  const { livekitUrl, apiKey, apiSecret } = requireDeps();
  let exhausted = false;
  try {
    const token = new AccessToken(apiKey, apiSecret, { identity: 'quota-check', ttl: '1m' });
    token.addGrant({ room: 'quota-check', roomJoin: true });
    const url = `${livekitUrl.replace(/^ws/, 'http').replace(/\/+$/, '')}/rtc/v1/validate?access_token=${encodeURIComponent(await token.toJwt())}`;
    const response = await fetch(url, { signal: AbortSignal.timeout(QUOTA_TIMEOUT_MS) });
    exhausted = response.status === 429;
  } catch (error) {
    console.warn('[PartilharTela] Não foi possível testar a cota do LiveKit:', error instanceof Error ? error.message : error);
    // Sem resposta: não muda nada (mantém o último resultado, ou LiveKit) e não grava cache, para tentar de novo.
    return quotaCache?.exhausted ?? false;
  }
  quotaCache = { at: now, exhausted };
  return exhausted;
}

/**
 * Modo da sala: fixado na primeira consulta. `livekitFailed` refaz o teste na hora (ignora o cache) e pode virar a sala
 * para P2P. `recheck` reavalia uma sala já fixada em LiveKit usando o cache de 60 s (consulta periódica dos clientes).
 */
export async function resolveRoomMode(code: string, livekitFailed = false, recheck = false): Promise<MediaMode> {
  if (configuredMode !== 'auto') {
    roomModes.set(code, configuredMode);
    return configuredMode;
  }
  const current = roomModes.get(code);
  if (current === 'p2p') return 'p2p';
  if (current === 'livekit' && !livekitFailed && !recheck) return 'livekit';
  const mode: MediaMode = (await livekitQuotaExhausted(livekitFailed)) ? 'p2p' : 'livekit';
  // Outra requisição pode ter fixado P2P enquanto esperávamos o teste.
  const final = roomModes.get(code) === 'p2p' ? 'p2p' : mode;
  roomModes.set(code, final);
  return final;
}

export function isP2pRoom(code: string): boolean {
  return roomModes.get(code) === 'p2p' || (configuredMode === 'p2p');
}

// ---------- Ticket ----------

interface TicketPayload {
  code: string;
  identity: string;
  name: string;
  avatarUrl?: string;
  exp: number;
}

function sign(payload: string): string {
  return createHmac('sha256', ticketSecret).update(payload).digest('base64url');
}

function createTicket(data: Omit<TicketPayload, 'exp'>): string {
  const payload = Buffer.from(JSON.stringify({ ...data, exp: Date.now() + TICKET_TTL_MS })).toString('base64url');
  return `${payload}.${sign(payload)}`;
}

function verifyTicket(ticket: unknown, code: string): TicketPayload | undefined {
  if (typeof ticket !== 'string' || ticket.length > 2048) return undefined;
  const [payload, signature, extra] = ticket.split('.');
  if (!payload || !signature || extra !== undefined) return undefined;
  const expected = Buffer.from(sign(payload));
  const given = Buffer.from(signature);
  if (expected.length !== given.length || !timingSafeEqual(expected, given)) return undefined;
  try {
    const data = JSON.parse(Buffer.from(payload, 'base64url').toString('utf8')) as Partial<TicketPayload>;
    if (typeof data.code !== 'string' || data.code !== code) return undefined;
    if (typeof data.identity !== 'string' || typeof data.name !== 'string') return undefined;
    if (typeof data.exp !== 'number' || data.exp <= Date.now()) return undefined;
    if (data.avatarUrl !== undefined && typeof data.avatarUrl !== 'string') return undefined;
    return data as TicketPayload;
  } catch {
    return undefined;
  }
}

/** Bloco `p2p` das respostas de /rooms e /rooms/:code/token. */
export function buildP2pInfo(code: string, who: { identity: string; name: string; avatarUrl?: string }) {
  const base = requireDeps().publicBaseUrl.replace(/^http/, 'ws');
  return {
    signalUrl: `${base}/rooms/${code}/signal`,
    ticket: createTicket({ code, identity: who.identity, name: who.name, ...(who.avatarUrl ? { avatarUrl: who.avatarUrl } : {}) }),
    iceServers,
    maxBitrate: p2pLimits.maxBitrate,
    maxViewers: p2pLimits.maxViewers
  };
}

// ---------- Sinalização ----------

interface PeerPublic {
  id: string;
  identity: string;
  name: string;
  avatarUrl?: string;
  sharing: boolean;
  hasAudio: boolean;
  audioMuted: boolean;
}

interface PeerEntry extends PeerPublic {
  socket: WebSocket;
}

const rooms = new Map<string, Map<string, PeerEntry>>();

function publicPeer(peer: PeerEntry): PeerPublic {
  const { socket: _socket, ...rest } = peer;
  return rest;
}

function send(socket: WebSocket, message: Record<string, unknown>): void {
  if (socket.readyState === socket.OPEN) socket.send(JSON.stringify(message));
}

function broadcast(code: string, message: Record<string, unknown>, exceptId?: string): void {
  for (const peer of rooms.get(code)?.values() ?? []) {
    if (peer.id !== exceptId) send(peer.socket, message);
  }
}

/** Avisa todos os sockets da sala que o RPG mudou. */
export function broadcastRpg(code: string, rpg: { version: number } | null): void {
  broadcast(code, { type: 'rpg', rpg });
}

/** Sala apagada/expirada: derruba os sockets e esquece o modo. */
export function dropRoom(code: string): void {
  roomModes.delete(code);
  const room = rooms.get(code);
  if (!room) return;
  for (const peer of room.values()) peer.socket.close(1001, 'Sala encerrada');
  rooms.delete(code);
}

export async function registerSignal(app: FastifyInstance): Promise<void> {
  await app.register(websocket, { options: { maxPayload: MAX_MESSAGE_BYTES } });

  app.get<{ Params: { code: string }; Querystring: { ticket?: string } }>(
    '/rooms/:code/signal',
    {
      websocket: true,
      config: { rateLimit: { max: 120, timeWindow: '1 minute' } },
      // Ticket inválido: recusa o upgrade com HTTP 401 (antes de virar WebSocket).
      preValidation: async (request, reply) => {
        const code = request.params.code.toUpperCase();
        if (!verifyTicket(request.query.ticket, code)) {
          return reply.code(401).send({ error: 'Ticket de sinalização inválido ou expirado.' });
        }
        if (!requireDeps().roomExists(code)) {
          return reply.code(404).send({ error: 'Sala inexistente ou expirada.' });
        }
      }
    },
    (socket, request) => {
      const code = request.params.code.toUpperCase();
      const ticket = verifyTicket(request.query.ticket, code);
      if (!ticket) {
        send(socket, { type: 'error', message: 'Ticket de sinalização inválido ou expirado.' });
        socket.close(1008, 'ticket inválido');
        return;
      }
      let room = rooms.get(code);
      if (room && room.size >= MAX_PEERS_PER_ROOM) {
        send(socket, { type: 'error', message: 'A sala está cheia.' });
        socket.close(1013, 'sala cheia');
        return;
      }
      if (!room) {
        room = new Map();
        rooms.set(code, room);
      }

      const self: PeerEntry = {
        id: randomUUID(),
        identity: ticket.identity,
        name: ticket.name,
        ...(ticket.avatarUrl ? { avatarUrl: ticket.avatarUrl } : {}),
        sharing: false,
        hasAudio: false,
        audioMuted: false,
        socket
      };
      const others = [...room.values()].map(publicPeer);
      room.set(self.id, self);
      send(socket, { type: 'welcome', self: self.id, peers: others, rpg: requireDeps().getRpg(code) });
      broadcast(code, { type: 'peer-joined', peer: publicPeer(self) }, self.id);

      let alive = true;
      let windowStart = Date.now();
      let windowCount = 0;
      const pinger = setInterval(() => {
        if (!alive) {
          socket.terminate();
          return;
        }
        alive = false;
        socket.ping();
      }, PING_INTERVAL_MS);
      socket.on('pong', () => {
        alive = true;
      });

      socket.on('message', (raw: Buffer, isBinary: boolean) => {
        alive = true;
        const now = Date.now();
        if (now - windowStart >= 1000) {
          windowStart = now;
          windowCount = 0;
        }
        if (++windowCount > MAX_MESSAGES_PER_SECOND) {
          socket.close(1008, 'muitas mensagens');
          return;
        }
        if (isBinary) return send(socket, { type: 'error', message: 'Mensagem inválida.' });
        let message: { type?: unknown; [key: string]: unknown };
        try {
          message = JSON.parse(raw.toString('utf8'));
        } catch {
          return send(socket, { type: 'error', message: 'Mensagem inválida.' });
        }
        if (typeof message !== 'object' || message === null) return send(socket, { type: 'error', message: 'Mensagem inválida.' });

        if (message.type === 'state') {
          if (typeof message.sharing !== 'boolean' || typeof message.hasAudio !== 'boolean' || typeof message.audioMuted !== 'boolean') {
            return send(socket, { type: 'error', message: 'Estado inválido.' });
          }
          self.sharing = message.sharing;
          self.hasAudio = message.hasAudio;
          self.audioMuted = message.audioMuted;
          broadcast(code, { type: 'peer-state', id: self.id, sharing: self.sharing, hasAudio: self.hasAudio, audioMuted: self.audioMuted }, self.id);
        } else if (message.type === 'signal') {
          const target = typeof message.to === 'string' ? rooms.get(code)?.get(message.to) : undefined;
          if (!target || message.data === undefined) return send(socket, { type: 'error', message: 'Destinatário não encontrado na sala.' });
          send(target.socket, { type: 'signal', from: self.id, data: message.data });
        } else {
          send(socket, { type: 'error', message: 'Tipo de mensagem desconhecido.' });
        }
      });

      socket.on('close', () => {
        clearInterval(pinger);
        const current = rooms.get(code);
        if (!current?.delete(self.id)) return;
        if (current.size === 0) rooms.delete(code);
        else broadcast(code, { type: 'peer-left', id: self.id });
      });
      socket.on('error', () => socket.terminate());
    }
  );
}
