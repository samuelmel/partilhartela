import { useEffect, useRef, useState, type JSX } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { createRoot } from 'react-dom/client';
import { DisconnectReason, RoomEvent, type Room } from 'livekit-client';
import { P2pRoom } from '../../../shared/ui/p2pRoom';
import { connectP2pReplacement, migrationNotice, useRoomModePoll } from '../../../shared/ui/roomMigration';
import { leaveFullscreen } from '../../../shared/ui/useFullscreen';
import { ConfirmDialog } from '../../../shared/ui/ConfirmDialog';
import { useDiscordSession } from './discordSession';
import { Home } from './Home';
import { UpdateBanner } from './UpdateBanner';
import { RoomScreen } from './RoomScreen';
import { connectRoom, requestGrant, tokenServer, type Session } from './session';
import '../../../shared/ui/base.css';
import '../../../shared/ui/room.css';
import './styles.css';

function lostConnectionMessage(reason: DisconnectReason | undefined, code: string): string {
  switch (reason) {
    case DisconnectReason.ROOM_DELETED:
      return `A sala ${code} foi encerrada.`;
    case DisconnectReason.DUPLICATE_IDENTITY:
      return 'Você entrou nesta sala em outra janela, então esta foi desconectada.';
    case DisconnectReason.PARTICIPANT_REMOVED:
      return 'Você foi removido da sala.';
    default:
      return `A conexão com a sala caiu. Entre de novo com o código ${code}.`;
  }
}

function App(): JSX.Element {
  const [session, setSession] = useState<Session>();
  const [homeCode, setHomeCode] = useState(() => new URLSearchParams(window.location.search).get('room')?.toUpperCase() ?? '');
  const [homeError, setHomeError] = useState('');
  const discord = useDiscordSession(tokenServer);
  const [autoJoin, setAutoJoin] = useState<string>();
  const [switchCode, setSwitchCode] = useState<string>();
  const [switching, setSwitching] = useState(false);
  const sessionRef = useRef<Session>();
  sessionRef.current = session;
  const joinFromLinkRef = useRef<(code: string) => void>(() => undefined);
  joinFromLinkRef.current = (code: string) => {
    const current = sessionRef.current;
    if (current) {
      if (current.code !== code) setSwitchCode(code);
      return;
    }
    setHomeCode(code);
    setHomeError('');
    setAutoJoin(code);
  };

  // Links partilhartela://join/CODIGO (botão do bot no Discord). Espera a sessão carregar para entrar com ela.
  useEffect(() => {
    if (discord.loading) return;
    const check = () => {
      void invoke<string | null>('consume_pending_join').then((code) => {
        if (code) joinFromLinkRef.current(code);
      });
    };
    check();
    const unlisten = listen('deeplink:join', check);
    return () => {
      void unlisten.then((off) => off());
    };
  }, [discord.loading]);

  // `done`: salas que já migraram (no máximo uma vez); `inflight`: migração em andamento; `leaving`: a pessoa saiu.
  const migrationRef = useRef<{ inflight?: Promise<boolean>; leaving: boolean; done: Set<string> }>({ leaving: false, done: new Set<string>() });

  /**
   * LiveKit -> P2P: conecta a sala direta, solta o LiveKit e troca `session.room`. Quem estava transmitindo
   * retoma sozinho: o ShareDock percebe a troca de sala e republica a mesma fonte pelo caminho P2P.
   */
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
      const next = await connectP2pReplacement({
        regrant: (failed) => requestGrant(current.code, nickname, failed),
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
      await from.disconnect().catch(() => undefined);
      setSession({ ...current, room: next, notice: migrationNotice });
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
    const nickname = room instanceof P2pRoom ? '' : room.localParticipant.name || 'Visitante';
    const onDisconnected = (reason?: DisconnectReason) => {
      if (reason === DisconnectReason.CLIENT_INITIATED) return;
      const definitive = reason === DisconnectReason.ROOM_DELETED
        || reason === DisconnectReason.DUPLICATE_IDENTITY
        || reason === DisconnectReason.PARTICIPANT_REMOVED;
      // Queda do LiveKit: antes de voltar à Home, vê se a sala passou para P2P (cota esgotada).
      void (async () => {
        const moved = !definitive && !(room instanceof P2pRoom) && await migrateRef.current(room, nickname, true);
        if (moved || sessionRef.current?.room !== room) return;
        void leaveFullscreen();
        setHomeCode(code);
        setHomeError(lostConnectionMessage(reason, code));
        setSession(undefined);
      })();
    };
    // Fechar a janela sai da sala na hora, sem deixar participante fantasma até o timeout.
    const onPageHide = () => void room.disconnect();
    const onP2pClosed = (reason: 'client' | 'lost', message?: string) => {
      if (reason === 'client') return;
      // A sala P2P caiu de vez: a transmissão nativa não tem mais para quem mandar.
      void invoke('stop_share').catch(() => undefined);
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
      stopListening = () => room.off(RoomEvent.Disconnected, onDisconnected);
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
    setHomeCode('');
    setHomeError('');
    setSession(undefined);
  }

  async function confirmSwitch(): Promise<void> {
    const code = switchCode;
    if (!code) return;
    setSwitching(true);
    try {
      await leave();
    } finally {
      setSwitching(false);
      setSwitchCode(undefined);
    }
    setHomeCode(code);
    setAutoJoin(code);
  }

  const screen = !session ? (
    <Home
      key={`${homeCode}-${homeError}`}
      initialCode={homeCode}
      initialError={homeError}
      discord={discord}
      autoJoin={autoJoin}
      onEnter={(next) => {
        setAutoJoin(undefined);
        setSession(next);
      }}
    />
  ) : (
    <RoomScreen session={session} onLeave={() => leave()} />
  );

  return (
    <>
      {screen}
      <UpdateBanner />
      <ConfirmDialog
        open={switchCode !== undefined}
        title="Trocar de sala?"
        description={`Você está numa sala e abriu o convite da sala ${switchCode ?? ''}. Sair da atual e entrar na nova?`}
        confirmLabel="Trocar de sala"
        busy={switching}
        onConfirm={() => void confirmSwitch()}
        onCancel={() => setSwitchCode(undefined)}
      />
    </>
  );
}

createRoot(document.getElementById('root')!).render(<App />);
