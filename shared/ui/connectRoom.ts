import { Room } from 'livekit-client';
import { P2pRoom, type P2pConfig } from './p2pRoom';
import { diagnoseConnectFailure, type RoomLike } from './roomState';
import { attachP2pShareSounds, attachShareSounds } from './shareSounds';

/** Resposta de `POST /rooms` e `POST /rooms/:code/token` (docs/p2p.md, seção 2). */
export type RoomGrant = {
  code: string;
  roomName: string;
  identity?: string;
  token: string;
  livekitUrl: string;
  /** Só vem para quem criou a sala: autoriza o modo RPG. */
  hostKey?: string;
  /** Apelido usado no pedido, para pedir o convite de novo (reconexão P2P). */
  nickname: string;
  mode: 'livekit' | 'p2p';
  p2p?: P2pConfig;
};

function readP2p(raw: unknown): P2pConfig | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const data = raw as Partial<P2pConfig>;
  if (typeof data.signalUrl !== 'string' || typeof data.ticket !== 'string') return undefined;
  return {
    signalUrl: data.signalUrl,
    ticket: data.ticket,
    iceServers: Array.isArray(data.iceServers) ? data.iceServers : [],
    maxBitrate: typeof data.maxBitrate === 'number' ? data.maxBitrate : 2_500_000,
    maxViewers: typeof data.maxViewers === 'number' ? data.maxViewers : 8
  };
}

/** Valida a resposta do servidor. Em P2P o token do LiveKit não é obrigatório. Devolve undefined se faltar algo. */
export function parseGrant(data: Record<string, unknown> | null, nickname: string): RoomGrant | undefined {
  if (!data || typeof data.code !== 'string') return undefined;
  const p2p = readP2p(data.p2p);
  const mode = data.mode === 'p2p' ? 'p2p' : 'livekit';
  const token = typeof data.token === 'string' ? data.token : '';
  const livekitUrl = typeof data.livekitUrl === 'string' ? data.livekitUrl : '';
  if (mode === 'p2p' ? !p2p : !token || !livekitUrl) return undefined;
  return {
    code: data.code,
    roomName: typeof data.roomName === 'string' ? data.roomName : '',
    identity: typeof data.identity === 'string' ? data.identity : undefined,
    token,
    livekitUrl,
    hostKey: typeof data.hostKey === 'string' ? data.hostKey : undefined,
    nickname,
    mode,
    p2p
  };
}

class LivekitConnectFailure extends Error {
  constructor(message: string, readonly quota: boolean) {
    super(message);
  }
}

async function connectLivekit(grant: RoomGrant): Promise<Room> {
  const room = new Room({
    adaptiveStream: true,
    dynacast: true,
    publishDefaults: { simulcast: false, videoCodec: 'h264' }
  });
  try {
    await room.connect(grant.livekitUrl, grant.token, { autoSubscribe: true });
    // Depois do connect: transmissões que já estavam na sala não tocam aviso.
    attachShareSounds(room);
    return room;
  } catch (error) {
    // Registra o erro original e o endereço (sem o token) que a mensagem amigável esconde.
    console.warn('[PartilharTela] Falha ao conectar no LiveKit:', grant.livekitUrl, error);
    await room.disconnect();
    const diagnosis = await diagnoseConnectFailure(error, grant.livekitUrl, grant.token);
    throw new LivekitConnectFailure(diagnosis.message, diagnosis.quota);
  }
}

async function connectP2p(grant: RoomGrant, regrant: (livekitFailed: boolean) => Promise<RoomGrant>): Promise<P2pRoom> {
  const config = grant.p2p;
  if (!config) throw new Error('O servidor de salas não mandou os dados da conexão direta. Tente de novo.');
  console.info('[PartilharTela] Sala em conexão direta (P2P):', grant.code);
  const room = new P2pRoom({
    config,
    identity: grant.identity ?? '',
    name: grant.nickname,
    refreshConfig: async () => {
      const next = await regrant(false);
      if (!next.p2p) throw new Error('O servidor não devolveu o convite da conexão direta.');
      return next.p2p;
    }
  });
  await room.connect();
  attachP2pShareSounds(room);
  return room;
}

/**
 * Conecta pelo modo que o servidor escolheu. Se o LiveKit recusar por cota (429), pede o convite de novo
 * com `livekitFailed` e segue o modo que voltar. `regrant` refaz `POST /rooms/:code/token`.
 */
export async function connectGrant(grant: RoomGrant, regrant: (livekitFailed: boolean) => Promise<RoomGrant>): Promise<RoomLike> {
  if (grant.mode === 'p2p') return connectP2p(grant, regrant);
  try {
    return await connectLivekit(grant);
  } catch (failure) {
    if (!(failure instanceof LivekitConnectFailure) || !failure.quota) throw failure;
    let next: RoomGrant;
    try {
      next = await regrant(true);
    } catch (error) {
      console.warn('[PartilharTela] Não foi possível pedir a sala em conexão direta:', error);
      throw failure;
    }
    if (next.mode !== 'p2p') throw failure;
    return connectP2p({ ...next, hostKey: grant.hostKey ?? next.hostKey }, regrant);
  }
}
