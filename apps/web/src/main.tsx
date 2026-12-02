import { useEffect, useMemo, useRef, useState, type JSX } from 'react';
import { createRoot } from 'react-dom/client';
import { ConnectionState, DisconnectReason, RoomEvent, Track, type Room } from 'livekit-client';
import { P2pRoom } from '../../../shared/ui/p2pRoom';
import { connectP2pReplacement, migrationNotice, useRoomModePoll } from '../../../shared/ui/roomMigration';
import { leaveFullscreen } from '../../../shared/ui/useFullscreen';
import { detectCaptureSupport } from './capture';
import { Home } from './Home';
import { RoomScreen } from './RoomScreen';
import { connectRoom, requestGrant, setRoomInUrl, tokenServer, type Session, type ShareHandoff } from './session';
import '../../../shared/ui/base.css';
import '../../../shared/ui/room.css';
import './styles.css';

function lostConnectionMessage(reason: DisconnectReason | undefined, code: string): string {
  switch (reason) {
    case DisconnectReason.ROOM_DELETED:
      return `A sala ${code} foi encerrada.`;
    case DisconnectReason.DUPLICATE_IDENTITY:
      return 'Você entrou nesta sala em outra aba, então esta foi desconectada.';
    case DisconnectReason.PARTICIPANT_REMOVED:
      return 'Você foi removido da sala.';
    default:
      return `A conexão com a sala caiu. Entre de novo com o código ${code}.`;
  }
}

/** Reaproveita a captura da tela que estava no LiveKit. Sem track viva, só avisa que havia transmissão (`sharing`). */
function readShareHandoff(room: Room, sharing: boolean): ShareHandoff | undefined {
  const screen = room.localParticipant.getTrackPublication(Track.Source.ScreenShare);
  const sound = room.localParticipant.getTrackPublication(Track.Source.ScreenShareAudio);
  const video = screen?.track?.mediaStreamTrack;
  if (video && video.readyState === 'live') {
    const audio = sound?.track?.mediaStreamTrack;
    return {
      video,
      audio: audio && audio.readyState === 'live' ? audio : undefined,
      audioMuted: sound?.isMuted ?? false,
      fps: Math.round(video.getSettings().frameRate ?? 30) || 30
    };
  }
  return sharing ? { audioMuted: false, fps: 30 } : undefined;
}

function App(): JSX.Element {
  const support = useMemo(detectCaptureSupport, []);
  const [session, setSession] = useState<Session>();
  const [homeCode, setHomeCode] = useState(() => new URLSearchParams(window.location.search).get('room')?.toUpperCase() ?? '');
  const [homeError, setHomeError] = useState('');
  const sessionRef = useRef<Session>();
  sessionRef.current = session;
  // `done`: salas que já migraram (no máximo uma vez); `inflight`: migração em andamento; `leaving`: a pessoa saiu.
  const migrationRef = useRef<{ inflight?: Promise<boolean>; leaving: boolean; done: Set<string> }>({ leaving: false, done: new Set<string>() });
  // Havia transmissão no LiveKit? Guardado por evento, porque numa queda o SDK já despublicou as tracks.
  const wasSharingRef = useRef(false);

  /** LiveKit -> P2P: conecta a sala direta, solta o LiveKit sem parar a captura e troca `session.room`. */
  async function migrateToP2p(from: Room, nickname: string, livekitFailed: boolean): Promise<boolean> {
    const state = migrationRef.current;
    // Já há uma migração (ex.: a consulta periódica) quando o LiveKit cai: espera por ela em vez de ir para a Home.
    // Se ela não migrou e esta chamada vem de uma queda, tenta de novo forçando o teste da cota.
    while (state.inflight) {
      if (await state.inflight) return true;
      if (!livekitFailed) return false;
    }
    const current = sessionRef.current;
    if (!current || current.room !== from || state.leaving || state.done.has(current.code)) return false;
    const run = runMigration(from, current, nickname, livekitFailed);
    state.inflight = run;
    try {
      return await run;
    } finally {
      if (state.inflight === run) state.inflight = undefined;
    }
  }

  async function runMigration(from: Room, current: Session, nickname: string, livekitFailed: boolean): Promise<boolean> {
    const state = migrationRef.current;
    try {
      const handoff = readShareHandoff(from, wasSharingRef.current);
      const next = await connectP2pReplacement({
        regrant: (failed) => requestGrant(`/rooms/${current.code}/token`, nickname, failed),
        connect: connectRoom,
        livekitFailed,
        hostKey: current.hostKey
      });
      if (!next) return false;
      if (sessionRef.current?.room !== from || state.leaving) {
        await next.disconnect();
        return false;
      }
      console.info('[PartilharTela] Migrando a sala', current.code, 'do LiveKit para a conexão direta (P2P).');
      state.done.add(current.code);
      // false = não para as tracks da captura: o P2P continua transmitindo com elas.
      await from.disconnect(false).catch(() => undefined);
      setSession({ ...current, room: next, notice: migrationNotice, handoff });
      return true;
    } catch (error) {
      console.warn('[PartilharTela] Não foi possível migrar a sala para a conexão direta:', error);
      return false;
    }
  }

  const migrateRef = useRef(migrateToP2p);
  migrateRef.current = migrateToP2p;
  const livekitNickname = session && !(session.room instanceof P2pRoom) ? session.room.localParticipant.name || 'Visitante' : '';
  useRoomModePoll(session?.room, session?.code, tokenServer, () => {
    const current = sessionRef.current;
    if (current && !(current.room instanceof P2pRoom)) void migrateRef.current(current.room, livekitNickname, false);
  });

  useEffect(() => {
    if (!session) return;
    const { room, code } = session;
    migrationRef.current.leaving = false;
    wasSharingRef.current = false;
    const goHome = (message: string) => {
      void leaveFullscreen();
      setHomeCode(code);
      setHomeError(message);
      setSession(undefined);
    };
    const nickname = room instanceof P2pRoom ? '' : room.localParticipant.name || 'Visitante';
    const onPublished = (publication: { source: Track.Source }) => {
      if (publication.source === Track.Source.ScreenShare) wasSharingRef.current = true;
    };
    const onUnpublished = (publication: { source: Track.Source }) => {
      if (publication.source === Track.Source.ScreenShare && !(room instanceof P2pRoom) && room.state === ConnectionState.Connected) {
        wasSharingRef.current = false;
      }
    };
    const onDisconnected = (reason?: DisconnectReason) => {
      if (reason === DisconnectReason.CLIENT_INITIATED) return;
      const definitive = reason === DisconnectReason.ROOM_DELETED
        || reason === DisconnectReason.DUPLICATE_IDENTITY
        || reason === DisconnectReason.PARTICIPANT_REMOVED;
      // Queda do LiveKit: antes de voltar à Home, vê se a sala passou para P2P (cota esgotada).
      void (async () => {
        const moved = !definitive && !(room instanceof P2pRoom) && await migrateRef.current(room, nickname, true);
        if (!moved && sessionRef.current?.room === room) goHome(lostConnectionMessage(reason, code));
      })();
    };
    // Fechar a aba sai da sala na hora, sem deixar participante fantasma até o timeout.
    const onPageHide = () => void room.disconnect();
    const onP2pClosed = (reason: 'client' | 'lost', message?: string) => {
      if (reason === 'client') return;
      void leaveFullscreen();
      setHomeCode(code);
      setHomeError(message ?? lostConnectionMessage(undefined, code));
      setSession(undefined);
    };
    let stopListening: () => void;
    if (room instanceof P2pRoom) {
      stopListening = room.onClosed(onP2pClosed);
    } else {
      room.on(RoomEvent.Disconnected, onDisconnected);
      room.on(RoomEvent.LocalTrackPublished, onPublished);
      room.on(RoomEvent.LocalTrackUnpublished, onUnpublished);
      stopListening = () => {
        room.off(RoomEvent.Disconnected, onDisconnected);
        room.off(RoomEvent.LocalTrackPublished, onPublished);
        room.off(RoomEvent.LocalTrackUnpublished, onUnpublished);
      };
    }
    window.addEventListener('pagehide', onPageHide);
    return () => {
      stopListening();
      window.removeEventListener('pagehide', onPageHide);
    };
  }, [session]);

  async function leave(): Promise<void> {
    if (!session) return;
    migrationRef.current.leaving = true;
    await leaveFullscreen();
    await session.room.disconnect();
    setRoomInUrl(undefined);
    setHomeCode('');
    setHomeError('');
    setSession(undefined);
  }

  if (!session) {
    return (
      <Home
        key={`${homeCode}-${homeError}`}
        initialCode={homeCode}
        initialError={homeError}
        support={support}
        onEnter={(next) => {
          setRoomInUrl(next.code);
          setSession(next);
        }}
      />
    );
  }

  return <RoomScreen session={session} support={support} onLeave={() => leave()} />;
}

createRoot(document.getElementById('root')!).render(<App />);
