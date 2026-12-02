import { connectGrant, parseGrant, type RoomGrant } from '../../../shared/ui/connectRoom';
import { RoomGoneError } from '../../../shared/ui/p2pRoom';
import type { RoomLike } from '../../../shared/ui/roomState';

export type { RoomGrant };

export const tokenServer = import.meta.env.VITE_TOKEN_SERVER_URL ?? 'http://localhost:8787';
// Página "latest" das Releases: o nome do .exe muda a cada versão, então não há link direto estável.
export const downloadUrl = import.meta.env.VITE_DOWNLOAD_URL ?? 'https://github.com/samuelmel/partilhartela/releases/latest';

/**
 * Transmissão que estava no ar quando a sala passou do LiveKit para o P2P. `video` é a track da captura, ainda viva
 * (o LiveKit foi desconectado sem pará-la); sem ela, a pessoa precisa clicar em "Voltar a transmitir" (getDisplayMedia exige gesto).
 */
export type ShareHandoff = { video?: MediaStreamTrack; audio?: MediaStreamTrack; audioMuted: boolean; fps: number };

/** `notice` = aviso único mostrado na sala (ex.: migração para P2P); `handoff` = transmissão a retomar no P2P. */
export type Session = { room: RoomLike; code: string; hostKey?: string; notice?: string; handoff?: ShareHandoff };

/** `/rooms` cria a sala; `/rooms/:code/token` entra numa existente. Mesmas rotas do desktop. */
export async function requestGrant(path: string, nickname: string, livekitFailed = false): Promise<RoomGrant> {
  let response: Response;
  try {
    response = await fetch(`${tokenServer}${path}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(livekitFailed ? { nickname, livekitFailed: true } : { nickname })
    });
  } catch {
    throw new Error('O servidor de salas não respondeu. Verifique sua internet; se ele estava parado, tente de novo em alguns segundos.');
  }

  const data = await response.json().catch(() => null) as Record<string, unknown> | null;
  if (response.status === 404) {
    throw new RoomGoneError('Essa sala não existe mais. Confira o código com quem te convidou.');
  }
  if (response.status === 429) {
    throw new Error('Muitas tentativas em pouco tempo. Espere um minuto e tente de novo.');
  }
  const grant = response.ok ? parseGrant(data, nickname) : undefined;
  if (!grant) {
    throw new Error(typeof data?.error === 'string' ? data.error : 'O servidor de salas recusou o pedido. Tente de novo.');
  }
  return grant;
}

/** Conecta pelo modo que o servidor escolheu (LiveKit ou conexão direta P2P). */
export function connectRoom(grant: RoomGrant): Promise<RoomLike> {
  return connectGrant(grant, (livekitFailed) => requestGrant(`/rooms/${grant.code}/token`, grant.nickname, livekitFailed));
}

const nicknameKey = 'partilhartela.nickname';

export function readNickname(): string {
  try {
    return window.localStorage.getItem(nicknameKey) ?? '';
  } catch {
    return '';
  }
}

export function storeNickname(nickname: string): void {
  try {
    window.localStorage.setItem(nicknameKey, nickname);
  } catch {
    // Sem armazenamento: o apelido só não é lembrado na próxima visita.
  }
}

export function inviteLink(code: string): string {
  return `${window.location.origin}${window.location.pathname}?room=${code}`;
}

export function setRoomInUrl(code: string | undefined): void {
  const url = new URL(window.location.href);
  if (code) url.searchParams.set('room', code);
  else url.searchParams.delete('room');
  window.history.replaceState(null, '', url);
}
