import { connectGrant, parseGrant, type RoomGrant } from '../../../shared/ui/connectRoom';
import { RoomGoneError } from '../../../shared/ui/p2pRoom';
import type { RoomLike } from '../../../shared/ui/roomState';

export type { RoomGrant };

// Token de sessão do Discord (quando logado): vai como Authorization nas rotas de sala.
let authToken: string | undefined;
export function setAuthToken(token: string | undefined): void {
  authToken = token;
}

function jsonHeaders(): Record<string, string> {
  return authToken ? { 'Content-Type': 'application/json', Authorization: `Bearer ${authToken}` } : { 'Content-Type': 'application/json' };
}

/** O servidor recusou a sessão do Discord (401): ela precisa ser apagada e o login refeito. */
export class SessionExpiredError extends Error {}

export const tokenServer = import.meta.env.VITE_TOKEN_SERVER_URL ?? 'http://localhost:8787';
export const webAppUrl = import.meta.env.VITE_WEB_APP_URL ?? '';

/** `notice` = aviso único mostrado na sala (ex.: migração para P2P). */
export type Session = { room: RoomLike; code: string; hostKey?: string; notice?: string };

/** `/rooms/:code/token` é a mesma rota usada pelo desktop e pela web. */
export async function requestGrant(code: string, nickname: string, livekitFailed = false): Promise<RoomGrant> {
  return postGrant(`/rooms/${code}/token`, nickname, livekitFailed);
}

/** `POST /rooms`: cria a sala e devolve o `hostKey` do criador (liga/desliga o modo RPG). */
export async function createRoomGrant(nickname: string): Promise<RoomGrant> {
  return postGrant('/rooms', nickname);
}

async function postGrant(path: string, nickname: string, livekitFailed = false): Promise<RoomGrant> {
  let response: Response;
  try {
    response = await fetch(`${tokenServer}${path}`, {
      method: 'POST',
      headers: jsonHeaders(),
      body: JSON.stringify(livekitFailed ? { nickname, livekitFailed: true } : { nickname })
    });
  } catch {
    throw new Error('O servidor de salas não respondeu. Verifique sua internet; se ele estava parado, tente de novo em alguns segundos.');
  }

  const data = await response.json().catch(() => null) as Record<string, unknown> | null;
  if (response.status === 401) {
    throw new SessionExpiredError(typeof data?.error === 'string' ? data.error : 'Sua sessão do Discord expirou. Entre de novo.');
  }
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
  return connectGrant(grant, (livekitFailed) => postGrant(`/rooms/${grant.code}/token`, grant.nickname, livekitFailed));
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
    // Sem armazenamento: o apelido só não é lembrado na próxima abertura.
  }
}

/** Convite: link da web quando configurado; sem ele, copia apenas o código. */
export function inviteText(code: string): string {
  return webAppUrl ? `${webAppUrl.replace(/\/$/, '')}/?room=${code}` : code;
}

/** Token do participante de transmissão (`<identity>-share`), entregue ao Rust. Só publica, não assiste. */
export async function requestShareGrant(code: string, nickname: string, identity: string): Promise<{ url: string; token: string }> {
  let response: Response;
  try {
    response = await fetch(`${tokenServer}/rooms/${code}/token`, {
      method: 'POST',
      headers: jsonHeaders(),
      body: JSON.stringify({ nickname, share: true, shareOf: identity })
    });
  } catch {
    throw new Error('O servidor de salas não respondeu. Tente de novo em alguns segundos.');
  }
  const data = await response.json().catch(() => null) as { token?: string; livekitUrl?: string; error?: string } | null;
  if (response.status === 401) throw new SessionExpiredError(data?.error ?? 'Sua sessão do Discord expirou. Entre de novo.');
  if (!response.ok || !data?.token || !data.livekitUrl) {
    throw new Error(data?.error ?? 'O servidor de salas recusou a transmissão. Tente de novo.');
  }
  return { url: data.livekitUrl, token: data.token };
}
