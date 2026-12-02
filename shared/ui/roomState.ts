import { useEffect, useState } from 'react';
import type { LocalShare, MediaSource, Member, RoomSnapshot, StreamItem } from './roomTypes';
import { emptySnapshot } from './roomTypes';
import { P2pRoom } from './p2pRoom';
import {
  ConnectionError,
  ConnectionErrorReason,
  ConnectionState,
  LocalVideoTrack,
  RemoteAudioTrack,
  RemoteVideoTrack,
  Room,
  RoomEvent,
  Track
} from 'livekit-client';

// Estado da sala lido sempre do SDK: a UI não guarda cópias próprias de tracks,
// então não sobram tiles fantasmas nem áudio de quem já saiu.

export type { LocalShare, MediaSource, Member, RoomSnapshot, StreamItem } from './roomTypes';
export { emptySnapshot } from './roomTypes';

/** A sala pode ser do LiveKit ou em conexão direta (P2P); a interface é a mesma. */
export type RoomLike = Room | P2pRoom;

const sources = new WeakMap<object, MediaSource>();
let sourceCounter = 0;

/** Adapta uma track do LiveKit à interface comum (a mesma instância por track, para o attach não repetir). */
function sourceOf(track: RemoteVideoTrack | RemoteAudioTrack | LocalVideoTrack): MediaSource {
  let source = sources.get(track);
  if (!source) {
    sourceCounter += 1;
    const key = track.sid ?? `lk-${sourceCounter}`;
    source = { key, attach: (element) => track.attach(element), detach: (element) => track.detach(element) };
    sources.set(track, source);
  }
  return source;
}

function displayName(participant: { name?: string }): string {
  return participant.name?.trim() || 'Visitante';
}

/** Metadata do participante = `{"discord":{"id","avatarUrl"}}`, assinada pelo servidor no token. */
export function avatarUrlOf(participant: { metadata?: string }): string | undefined {
  if (!participant.metadata) return undefined;
  try {
    const url: unknown = (JSON.parse(participant.metadata) as { discord?: { avatarUrl?: unknown } })?.discord?.avatarUrl;
    return typeof url === 'string' && url.startsWith('https://cdn.discordapp.com/') ? url : undefined;
  } catch {
    return undefined;
  }
}

/**
 * O app nativo transmite por um segundo participante (`<identity>-share`) com `{"shareOf": identity}`
 * na metadata. Devolve a identity do dono, ou undefined para participantes comuns.
 * Sem login o valor é só o que o cliente informou: serve para agrupar na interface, não para autorizar.
 */
export function shareOwnerOf(participant: { metadata?: string }): string | undefined {
  if (!participant.metadata) return undefined;
  try {
    const owner: unknown = (JSON.parse(participant.metadata) as { shareOf?: unknown })?.shareOf;
    return typeof owner === 'string' && owner.length > 0 ? owner : undefined;
  } catch {
    return undefined;
  }
}

/** Identity "lógica" de quem transmite: o dono, quando o participante é uma transmissão nativa. */
export function logicalIdentity(participant: { identity: string; metadata?: string }): string {
  return shareOwnerOf(participant) ?? participant.identity;
}

export function readRoomSnapshot(room: Room): RoomSnapshot {
  const streams: StreamItem[] = [];
  const audio: Record<string, MediaSource> = {};
  const local = room.localParticipant;
  const localScreen = local.getTrackPublication(Track.Source.ScreenShare);
  const localAudio = local.getTrackPublication(Track.Source.ScreenShareAudio);
  const localVideo = localScreen?.track instanceof LocalVideoTrack ? localScreen.track : undefined;
  const members: Member[] = [
    { identity: local.identity, name: displayName(local), avatarUrl: avatarUrlOf(local), isLocal: true, sharing: Boolean(localVideo) }
  ];

  const sharingOwners = new Set<string>();
  let ownNativeShare = false;

  for (const participant of room.remoteParticipants.values()) {
    const screen = participant.getTrackPublication(Track.Source.ScreenShare);
    const sound = participant.getTrackPublication(Track.Source.ScreenShareAudio);
    const owner = shareOwnerOf(participant);

    if (owner !== undefined) {
      // Transmissão do app nativo: não é uma pessoa da sala; pertence ao dono.
      const isOwn = owner === local.identity;
      const ownerName = isOwn ? displayName(local) : displayName(room.remoteParticipants.get(owner) ?? participant);
      if (isOwn) {
        // Nunca assina o próprio áudio: tocaria o som da pessoa com atraso.
        if (sound && (sound.isSubscribed || sound.isDesired)) sound.setSubscribed(false);
      } else if (sound?.track instanceof RemoteAudioTrack) {
        audio[owner] = sourceOf(sound.track);
      }
      if (screen?.track instanceof RemoteVideoTrack) {
        streams.push({
          id: screen.trackSid,
          identity: owner,
          name: isOwn ? 'Sua tela' : ownerName,
          avatarUrl: avatarUrlOf(isOwn ? local : room.remoteParticipants.get(owner) ?? participant),
          track: sourceOf(screen.track),
          own: isOwn
        });
      }
      if (screen) {
        if (isOwn) ownNativeShare = true;
        else sharingOwners.add(owner);
      }
      continue;
    }

    if (screen?.track instanceof RemoteVideoTrack) {
      streams.push({
        id: screen.trackSid,
        identity: participant.identity,
        name: displayName(participant),
        avatarUrl: avatarUrlOf(participant),
        track: sourceOf(screen.track)
      });
    }
    if (sound?.track instanceof RemoteAudioTrack) {
      audio[participant.identity] = sourceOf(sound.track);
    }
    members.push({
      identity: participant.identity,
      name: displayName(participant),
      avatarUrl: avatarUrlOf(participant),
      isLocal: false,
      sharing: Boolean(screen)
    });
  }

  for (const member of members) {
    if (sharingOwners.has(member.identity)) member.sharing = true;
  }
  if (ownNativeShare) members[0].sharing = true;

  return {
    streams,
    audio,
    members,
    issues: [],
    local: { video: localVideo ? sourceOf(localVideo) : undefined, hasAudio: Boolean(localAudio?.track), audioMuted: localAudio?.isMuted ?? false }
  };
}

const snapshotEvents = [
  RoomEvent.Connected,
  RoomEvent.Reconnected,
  RoomEvent.ParticipantConnected,
  RoomEvent.ParticipantDisconnected,
  RoomEvent.ParticipantNameChanged,
  RoomEvent.ParticipantMetadataChanged,
  RoomEvent.TrackPublished,
  RoomEvent.TrackUnpublished,
  RoomEvent.TrackSubscribed,
  RoomEvent.TrackUnsubscribed,
  RoomEvent.TrackMuted,
  RoomEvent.TrackUnmuted,
  RoomEvent.LocalTrackPublished,
  RoomEvent.LocalTrackUnpublished
] as const;

export function useRoomSnapshot(room: RoomLike | undefined): RoomSnapshot {
  const [snapshot, setSnapshot] = useState<RoomSnapshot>(emptySnapshot);

  useEffect(() => {
    if (!room) {
      setSnapshot(emptySnapshot);
      return;
    }
    if (room instanceof P2pRoom) {
      const update = () => setSnapshot(room.getSnapshot());
      update();
      return room.subscribe(update);
    }
    const update = () => setSnapshot(readRoomSnapshot(room));
    update();
    for (const event of snapshotEvents) room.on(event, update);
    return () => {
      for (const event of snapshotEvents) room.off(event, update);
    };
  }, [room]);

  return snapshot;
}

function p2pToConnectionState(state: ReturnType<P2pRoom['getConnectionState']>): ConnectionState {
  switch (state) {
    case 'connected':
      return ConnectionState.Connected;
    case 'connecting':
      return ConnectionState.Connecting;
    case 'reconnecting':
      return ConnectionState.Reconnecting;
    default:
      return ConnectionState.Disconnected;
  }
}

export function useConnectionState(room: RoomLike | undefined): ConnectionState {
  const read = (target: RoomLike | undefined): ConnectionState =>
    target instanceof P2pRoom ? p2pToConnectionState(target.getConnectionState()) : target?.state ?? ConnectionState.Disconnected;
  const [state, setState] = useState<ConnectionState>(read(room));

  useEffect(() => {
    if (!room) return;
    setState(read(room));
    if (room instanceof P2pRoom) {
      return room.subscribe(() => setState(read(room)));
    }
    const update = (next: ConnectionState) => setState(next);
    room.on(RoomEvent.ConnectionStateChanged, update);
    return () => {
      room.off(RoomEvent.ConnectionStateChanged, update);
    };
  }, [room]);

  return state;
}

/** Navegadores bloqueiam áudio sem interação; `blocked` vem da própria fonte (SDK ou elemento de áudio). */
export function useAudioPlayback(room: RoomLike | undefined): { blocked: boolean; start: () => Promise<void> } {
  const [blocked, setBlocked] = useState(false);

  useEffect(() => {
    if (!room) return;
    if (room instanceof P2pRoom) {
      const update = () => setBlocked(room.isAudioBlocked());
      update();
      return room.subscribe(update);
    }
    const update = () => setBlocked(!room.canPlaybackAudio);
    update();
    room.on(RoomEvent.AudioPlaybackStatusChanged, update);
    return () => {
      room.off(RoomEvent.AudioPlaybackStatusChanged, update);
    };
  }, [room]);

  return {
    blocked,
    start: async () => {
      if (room instanceof P2pRoom) {
        await room.startAudio();
        setBlocked(room.isAudioBlocked());
        return;
      }
      await room?.startAudio();
      setBlocked(!(room?.canPlaybackAudio ?? true));
    }
  };
}

/**
 * Muta/desmuta o áudio que ESTE participante transmite. Usa o mute da publicação
 * (desabilita a MediaStreamTrack e avisa o servidor), sem parar a captura: desmutar
 * reaproveita a mesma fonte e o vídeo segue intacto.
 */
export async function setShareAudioMuted(room: Room, muted: boolean): Promise<void> {
  const publication = room.localParticipant.getTrackPublication(Track.Source.ScreenShareAudio);
  if (!publication?.track) {
    throw new Error('Esta transmissão não tem áudio para mutar.');
  }
  if (muted) await publication.mute();
  else await publication.unmute();
}

export function describeConnectError(error: unknown): string {
  if (error instanceof ConnectionError && error.reason === ConnectionErrorReason.NotAllowed) {
    return 'O convite expirou ou é inválido. Entre de novo pelo código da sala.';
  }
  return 'Não foi possível conectar ao servidor de mídia. Verifique sua internet e tente de novo.';
}

export type ConnectDiagnosis = { message: string; quota: boolean };

/**
 * Pergunta ao LiveKit o motivo da recusa: o SDK troca o HTTP 429 (cota de minutos esgotada) por um
 * erro genérico de conexão, que pareceria problema de internet. `quota` liga o modo P2P de reserva.
 */
export async function diagnoseConnectFailure(error: unknown, livekitUrl: string, token: string): Promise<ConnectDiagnosis> {
  try {
    const base = livekitUrl.replace(/^ws/, 'http').replace(/\/+$/, '');
    const response = await fetch(`${base}/rtc/v1/validate`, {
      headers: { Authorization: `Bearer ${token}` },
      signal: AbortSignal.timeout(5000)
    });
    if (response.status === 429) {
      return { message: 'O limite de uso do servidor de mídia acabou. Avise quem administra o PartilharTela.', quota: true };
    }
  } catch {
    // Sem resposta do LiveKit: fica a mensagem geral.
  }
  return { message: describeConnectError(error), quota: false };
}

export async function describeConnectFailure(error: unknown, livekitUrl: string, token: string): Promise<string> {
  return (await diagnoseConnectFailure(error, livekitUrl, token)).message;
}

export type ConnectionTone = 'ok' | 'warn' | 'off';

export function describeConnection(state: ConnectionState): { label: string; tone: ConnectionTone } {
  switch (state) {
    case ConnectionState.Connected:
      return { label: 'Conectado', tone: 'ok' };
    case ConnectionState.Connecting:
      return { label: 'Conectando…', tone: 'warn' };
    case ConnectionState.Reconnecting:
    case ConnectionState.SignalReconnecting:
      return { label: 'Reconectando…', tone: 'warn' };
    default:
      return { label: 'Desconectado', tone: 'off' };
  }
}
