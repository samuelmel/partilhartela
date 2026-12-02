import { useState, type JSX } from 'react';
import { ConnectionState } from 'livekit-client';
import { AlertIcon, BrandMark, DownloadIcon, LeaveIcon, ScreenIcon, UsersIcon } from '../../../shared/ui/icons';
import { ConfirmDialog } from '../../../shared/ui/ConfirmDialog';
import { P2pRoom } from '../../../shared/ui/p2pRoom';
import { RoomSidebar } from '../../../shared/ui/RoomSidebar';
import { RpgControl } from '../../../shared/ui/RpgControl';
import { useRpgMode } from '../../../shared/ui/rpgMode';
import { Stage } from '../../../shared/ui/Stage';
import { useAudioPlayback, useConnectionState, useRoomSnapshot } from '../../../shared/ui/roomState';
import type { CaptureSupport } from './capture';
import { downloadUrl, inviteLink, tokenServer, type Session } from './session';
import { P2pShareDock } from './P2pShareDock';
import { ShareDock } from './ShareDock';

async function copyInvite(code: string): Promise<void> {
  const link = inviteLink(code);
  try {
    await navigator.clipboard.writeText(link);
  } catch {
    throw new Error(`Copie manualmente: ${link}`);
  }
}

export function RoomScreen({
  session,
  support,
  onLeave
}: {
  session: Session;
  support: CaptureSupport;
  onLeave: () => void | Promise<void>;
}): JSX.Element {
  const { room, code, hostKey } = session;
  const p2p = room instanceof P2pRoom;
  const snapshot = useRoomSnapshot(room);
  const rpg = useRpgMode(room, tokenServer, code);
  const names = Object.fromEntries(snapshot.members.map((member) => [member.identity, member.name]));
  const connection = useConnectionState(room);
  const playback = useAudioPlayback(room);
  const [panelOpen, setPanelOpen] = useState(false);
  const [leaveConfirmOpen, setLeaveConfirmOpen] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [playbackError, setPlaybackError] = useState('');
  const [dismissedNotice, setDismissedNotice] = useState('');
  const reconnecting = connection === ConnectionState.Reconnecting || connection === ConnectionState.SignalReconnecting;
  const me = snapshot.members.find((member) => member.isLocal)?.name ?? 'Você';

  async function enableSound(): Promise<void> {
    try {
      await playback.start();
      setPlaybackError('');
    } catch {
      setPlaybackError('O navegador ainda bloqueou o som. Clique em "Ativar som" mais uma vez.');
    }
  }

  async function confirmLeave(): Promise<void> {
    setLeaving(true);
    try {
      await onLeave();
    } finally {
      setLeaving(false);
      setLeaveConfirmOpen(false);
    }
  }

  return (
    <div className="room-shell">
      <RoomSidebar
        code={code}
        members={snapshot.members}
        connection={connection}
        p2p={p2p}
        p2pMaxViewers={room instanceof P2pRoom ? room.limits.maxViewers : undefined}
        copyLabel="Copiar link de convite"
        onCopy={() => copyInvite(code)}
        onLeave={() => setLeaveConfirmOpen(true)}
        open={panelOpen}
        onClose={() => setPanelOpen(false)}
      >
        {hostKey && <RpgControl tokenServer={tokenServer} code={code} hostKey={hostKey} rpg={rpg} />}
      </RoomSidebar>
      {panelOpen && <button type="button" className="side-backdrop" aria-label="Fechar painel da sala" onClick={() => setPanelOpen(false)} />}

      <main className="room-main">
        <header className="room-head">
          <button
            type="button"
            className="room-brand"
            onClick={() => setLeaveConfirmOpen(true)}
            aria-label="Voltar ao início (sair da sala)"
            title="Voltar ao início"
          >
            <BrandMark size={24} />
          </button>
          <button type="button" className="icon-btn only-narrow" onClick={() => setPanelOpen(true)} aria-label="Código da sala e participantes">
            <UsersIcon />
          </button>
          <h1>
            Sala {code}
            <span> {snapshot.members.length} {snapshot.members.length === 1 ? 'pessoa' : 'pessoas'}</span>
          </h1>
          <a className="btn btn-quiet only-wide" href={downloadUrl} target="_blank" rel="noreferrer">
            <DownloadIcon size={16} />App para Windows
          </a>
          <button type="button" className="btn btn-quiet only-wide" onClick={() => setLeaveConfirmOpen(true)}>
            <LeaveIcon size={16} />Sair da sala
          </button>
          <button type="button" className="icon-btn only-narrow" onClick={() => setLeaveConfirmOpen(true)} aria-label="Sair da sala">
            <LeaveIcon />
          </button>
        </header>

        <div className="banners">
          {session.notice && session.notice !== dismissedNotice && (
            <p className="notice" role="status">
              <AlertIcon size={18} />
              <span>{session.notice}</span>
              <button type="button" className="btn btn-quiet" onClick={() => setDismissedNotice(session.notice ?? '')}>Ok</button>
            </p>
          )}
          {reconnecting && (
            <p className="notice notice-warn" role="status"><span className="spinner" aria-hidden="true" />Conexão instável. Reconectando à sala…</p>
          )}
          {snapshot.issues.map((issue) => (
            <p key={issue} className="notice notice-warn" role="status"><AlertIcon size={18} /><span>{issue}</span></p>
          ))}
          {playback.blocked && Object.keys(snapshot.audio).length > 0 && (
            <p className="notice" role="status">
              <AlertIcon size={18} />
              <span>{playbackError || 'O navegador pausou o som da transmissão até você permitir.'}</span>
              <button type="button" className="btn btn-primary" onClick={() => void enableSound()}>Ativar som</button>
            </p>
          )}
        </div>

        <Stage
          streams={snapshot.streams}
          audio={snapshot.audio}
          local={snapshot.local.video ? { track: snapshot.local.video, name: me } : undefined}
          rpg={rpg}
          names={names}
          empty={
            <div className="stage-empty">
              <ScreenIcon size={36} />
              <h2>Ninguém está transmitindo</h2>
              <p>
                {support.ok
                  ? <>Comece pelo botão <strong>Compartilhar minha tela</strong> ou mande o código <strong>{code}</strong> para alguém transmitir.</>
                  : <>Quando alguém transmitir na sala <strong>{code}</strong>, a tela aparece aqui.</>}
              </p>
            </div>
          }
        />

        {room instanceof P2pRoom
          ? <P2pShareDock room={room} local={snapshot.local} support={support} rpgActive={rpg.active} handoff={session.handoff} />
          : <ShareDock room={room} local={snapshot.local} support={support} />}
      </main>

      <ConfirmDialog
        open={leaveConfirmOpen}
        title="Sair da sala?"
        description={`Você vai sair da sala ${code}. Se estiver transmitindo, a transmissão é encerrada para todos.`}
        confirmLabel="Sair da sala"
        busy={leaving}
        onConfirm={() => void confirmLeave()}
        onCancel={() => setLeaveConfirmOpen(false)}
      />
    </div>
  );
}
