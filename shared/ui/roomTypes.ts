// Tipos do estado da sala que não dependem de nenhum SDK: a mesma interface lê tanto a sala do
// LiveKit quanto a sala em conexão direta (P2P). O `Stage` só precisa ligar uma fonte a um
// <video>/<audio>, então tracks do LiveKit e MediaStreams do WebRTC entram pela mesma porta.

/** Algo que sabe tocar num <video>/<audio>. `RemoteVideoTrack` do LiveKit e `StreamSource` do P2P cabem aqui. */
export type MediaSource = {
  /** Identifica a fonte: muda quando a mídia é outra (o componente refaz o attach). */
  readonly key: string;
  attach(element: HTMLMediaElement): unknown;
  detach(element: HTMLMediaElement): unknown;
};

/** `avatarUrl` vem da metadata do token quando o participante entrou com o Discord. */
export type StreamItem = {
  id: string;
  identity: string;
  name: string;
  avatarUrl?: string;
  track: MediaSource;
  /** Transmissão da própria pessoa vinda do app nativo (Rust): mostrada como "Sua tela", sem áudio. */
  own?: boolean;
};
export type Member = { identity: string; name: string; avatarUrl?: string; isLocal: boolean; sharing: boolean };
export type LocalShare = { video?: MediaSource; hasAudio: boolean; audioMuted: boolean };
export type RoomSnapshot = {
  streams: StreamItem[];
  /** Áudio da tela compartilhada, por identity do apresentador. */
  audio: Record<string, MediaSource>;
  members: Member[];
  local: LocalShare;
  /** Avisos de conexão que a sala quer mostrar (ex.: P2P que não conectou com um apresentador). */
  issues: string[];
};

export const emptySnapshot: RoomSnapshot = {
  streams: [],
  audio: {},
  members: [],
  local: { hasAudio: false, audioMuted: false },
  issues: []
};
