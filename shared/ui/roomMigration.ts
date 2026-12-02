import { useEffect, useRef } from 'react';
import type { RoomGrant } from './connectRoom';
import { P2pRoom } from './p2pRoom';
import type { RoomLike } from './roomState';

// Migração do LiveKit para o P2P no meio da sessão (docs/p2p.md, seção 6).

/** Intervalo da consulta `GET /rooms/:code/mode` feita por quem está numa sala LiveKit. */
export const MODE_POLL_MS = 30_000;

export const migrationNotice = 'O servidor de mídia atingiu o limite; a sala passou para conexão direta.';

/** Modo atual da sala segundo o servidor. `undefined` = sem resposta útil (rede fora, sala sumiu): não muda nada. */
export async function fetchRoomMode(tokenServer: string, code: string): Promise<'livekit' | 'p2p' | undefined> {
  try {
    const response = await fetch(`${tokenServer}/rooms/${code}/mode`, { cache: 'no-store' });
    if (!response.ok) return undefined;
    const data = await response.json().catch(() => null) as { mode?: unknown } | null;
    return data?.mode === 'p2p' || data?.mode === 'livekit' ? data.mode : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Pede o convite de novo e, se o servidor mandar o modo P2P, conecta a sala P2P.
 * Devolve `undefined` quando o servidor ainda manda LiveKit (nada a migrar).
 * `livekitFailed` = a conexão LiveKit caiu: o servidor refaz o teste da cota ignorando o cache.
 */
export async function connectP2pReplacement(options: {
  regrant: (livekitFailed: boolean) => Promise<RoomGrant>;
  connect: (grant: RoomGrant) => Promise<RoomLike>;
  livekitFailed: boolean;
  hostKey?: string;
}): Promise<P2pRoom | undefined> {
  const grant = await options.regrant(options.livekitFailed);
  if (grant.mode !== 'p2p') return undefined;
  const room = await options.connect({ ...grant, hostKey: options.hostKey ?? grant.hostKey });
  if (room instanceof P2pRoom) return room;
  await room.disconnect();
  return undefined;
}

/** Em sala LiveKit, consulta o modo a cada 30 s e chama `onP2p` quando o servidor passar a sala para P2P. */
export function useRoomModePoll(room: RoomLike | undefined, code: string | undefined, tokenServer: string, onP2p: () => void): void {
  const onP2pRef = useRef(onP2p);
  onP2pRef.current = onP2p;
  useEffect(() => {
    if (!room || !code || room instanceof P2pRoom) return;
    let busy = false;
    let stopped = false;
    const timer = window.setInterval(() => {
      if (busy) return;
      busy = true;
      void fetchRoomMode(tokenServer, code).then((mode) => {
        if (!stopped && mode === 'p2p') onP2pRef.current();
      }).finally(() => {
        busy = false;
      });
    }, MODE_POLL_MS);
    return () => {
      stopped = true;
      window.clearInterval(timer);
    };
  }, [room, code, tokenServer]);
}
