# Modo P2P (reserva quando o LiveKit não está disponível)

O LiveKit continua sendo o caminho padrão. Quando a cota dele acaba (HTTP 429 em `/rtc/v1/validate`) ou o servidor
está configurado para isso, a sala passa a funcionar em **modo P2P**: quem transmite manda a tela direto para cada
espectador por WebRTC, e o servidor Fastify só faz a sinalização (WebSocket). Não há SFU nem TURN.

Limitações assumidas:

- Sem TURN: redes com NAT simétrico (parte do 4G/CGNAT e redes corporativas) podem não conectar. Usamos só STUN.
- O upload de quem transmite é multiplicado pelo número de espectadores. Por isso o bitrate em P2P é limitado a
  **2,5 Mbps por espectador** (`p2p.maxBitrate`) e cada transmissão aceita **até 8 espectadores** (`p2p.maxViewers`).
- O estado da sinalização fica só em memória no servidor. No Render grátis um reinício (deploy ou hibernação) apaga
  as salas do SQLite e, sem `P2P_TICKET_SECRET`, invalida os tickets: a sala P2P acaba e os clientes voltam para a
  tela inicial com aviso. Com o LiveKit a mídia sobrevive ao reinício; em P2P, não.
- Se a cota acaba com a sala já aberta no LiveKit, quem estava lá migra sozinho para P2P (seção 6). Enquanto isso não
  acontece (até ~30 s, mais o cache de 60 s do teste), os dois grupos podem ficar separados. A mídia não sobrevive à troca:
  quem transmitia precisa republicar (automático quando possível). O Modo RPG é avisado aos dois.

## 1. Escolha do modo (servidor)

Variável `MEDIA_MODE` = `auto` (padrão) | `livekit` | `p2p`.

- `livekit`/`p2p`: sempre esse modo.
- `auto`: o servidor testa o LiveKit com um token próprio em `GET <LIVEKIT_URL em http(s)>/rtc/v1/validate?access_token=...`.
  Resposta 429 = cota esgotada → P2P. O resultado fica em cache por 60 s. Erro de rede no teste não muda nada (fica LiveKit).
- **O modo é fixado por sala** na primeira vez que alguém pede token e fica em memória (`Map<code, mode>`). Uma sala que
  virou P2P continua P2P até o processo reiniciar. Assim todos que entram depois usam o mesmo modo; quem já
  estava no LiveKit quando a cota acabou migra pela seção 6.
- Se o cliente tentou o LiveKit e recebeu 429 (detectado por `describeConnectFailure`), ele pede o token de novo com
  `livekitFailed: true` no corpo. O servidor refaz o teste na hora (ignora o cache) e, confirmando 429, marca a sala como P2P.

## 2. Resposta de `POST /rooms` e `POST /rooms/:code/token`

Os campos atuais continuam (`code`, `roomName`, `identity`, `token`, `livekitUrl`, `hostKey?`, `expiresIn`). Novos:

```jsonc
{
  "mode": "livekit" | "p2p",
  "p2p": {                          // sempre presente
    "signalUrl": "wss://host/rooms/ABC123/signal",   // ws:// em dev
    "ticket": "<payload base64url>.<hmac base64url>",
    "iceServers": [{ "urls": ["stun:stun.l.google.com:19302", "stun:stun.cloudflare.com:3478"] }],
    "maxBitrate": 2500000,
    "maxViewers": 8
  }
}
```

Corpo aceito em `/rooms/:code/token`: `nickname`, `share`, `shareOf` (como hoje) e `livekitFailed?: boolean`.
Em P2P o app Windows **não** pede token de transmissão: o próprio webview é o participante.

Ticket: HMAC-SHA256 com `P2P_TICKET_SECRET` (se ausente, segredo aleatório gerado ao subir o processo). Payload JSON:
`{ code, identity, name, avatarUrl?, exp }`, validade de 15 min (só vale para abrir o WebSocket).

## 3. WebSocket de sinalização

`GET /rooms/:code/signal?ticket=...` (`@fastify/websocket`). O ticket precisa ser válido, não expirado e do mesmo `code`.
Cada conexão ganha um `peerId` (uuid) diferente da identity, porque a mesma pessoa pode abrir duas abas. Limites: 24
conexões por sala, mensagem até 64 KB, 50 mensagens/s por conexão (acima disso a conexão é fechada com código 1008).
Ping do servidor a cada 25 s; conexão sem pong é derrubada.

Todas as mensagens são JSON com `type`.

Servidor → cliente:

| type | campos |
|---|---|
| `welcome` | `self: peerId`, `peers: Peer[]` (sem o próprio), `rpg: { version } \| null` |
| `peer-joined` | `peer: Peer` |
| `peer-left` | `id: peerId` |
| `peer-state` | `id`, `sharing`, `hasAudio`, `audioMuted` |
| `signal` | `from: peerId`, `data` (repassado sem alteração) |
| `rpg` | `rpg: { version } \| null` |
| `error` | `message` (pt-BR) |

`Peer = { id, identity, name, avatarUrl?, sharing, hasAudio, audioMuted }`.

Cliente → servidor:

| type | campos |
|---|---|
| `state` | `sharing: boolean`, `hasAudio: boolean`, `audioMuted: boolean` → o servidor guarda e manda `peer-state` aos outros |
| `signal` | `to: peerId`, `data` → o servidor só repassa se `to` estiver na mesma sala |

O RPG (`PUT/DELETE /rooms/:code/rpg`) manda `{type:"rpg"}` a todos os sockets da sala. Em sala P2P o servidor
não chama o `RoomServiceClient` (o LiveKit está sem cota); em sala LiveKit continua atualizando a metadata como hoje.

## 4. Negociação de mídia (dentro de `signal.data`)

Sem trickle ICE: cada lado espera a coleta de candidatos terminar (`iceGatheringState === "complete"`, limite de 3 s)
e manda o SDP completo. Uma `RTCPeerConnection` por par (transmissor → espectador), só de ida.

1. O espectador vê um peer com `sharing: true` e manda `{ kind: "request" }` para ele.
2. O transmissor cria a conexão (vídeo H.264 `sendonly`, mais áudio Opus `sendonly` se houver), limita o vídeo a
   `min(qualidade escolhida, p2p.maxBitrate)` e responde `{ kind: "offer", sdp }`. Acima de `maxViewers`, responde
   `{ kind: "busy" }`.
3. O espectador responde `{ kind: "answer", sdp }`.
4. Qualquer lado encerra com `{ kind: "close" }`. Ao parar de transmitir, o transmissor manda `close` a todos e
   publica `state` com `sharing: false`. Em `peer-left`, o outro lado fecha a conexão daquele peer.
5. Falha de ICE ou conexão `failed`: o espectador espera 2 s e manda `request` de novo, até 3 tentativas. Depois disso,
   mostra "Não foi possível receber a tela de <nome> por conexão direta. A rede de um dos dois bloqueia P2P."
6. Áudio mutado: o transmissor para de enviar o áudio (`track.enabled = false` no navegador; no Rust deixa de empurrar
   amostras) e publica `state` com `audioMuted: true`.

## 5. App Windows (Rust)

O webview faz o WebSocket e repassa a negociação ao Rust por comandos Tauri. O Rust mantém um `PeerConnection` do
`libwebrtc` por espectador, com o H.264 já codificado pelo encoder do Windows (backend `PreEncoded`) e o áudio do
loopback WASAPI. Captura, encoder e áudio são os mesmos do modo LiveKit.

Comandos novos (registrados em `lib.rs`):

| comando | argumentos | retorno |
|---|---|---|
| `p2p_start_share` | `quality`, `audio`, `source?`, `audioPid?`, `maxBitrate: u32` | `()`; emite os mesmos eventos de estado do `start_share` |
| `p2p_add_viewer` | `peerId: String`, `iceServers: [{ urls: string[], username?, credential? }]` | `String` = SDP da oferta (ICE completo) |
| `p2p_accept_answer` | `peerId`, `sdp` | `()` |
| `p2p_remove_viewer` | `peerId` | `()` |
| `p2p_set_rpg` | `active: bool` | `()`; o webview chama ao entrar no ar e a cada mudança do Modo RPG |

`stop_share` e `set_share_audio_muted` funcionam nos dois modos. Evento novo `p2p-viewer-state` com
`{ peerId, state: "connected" | "failed" | "closed" }`. Ao entrar um espectador novo, o Rust força um quadro-chave.
No modo RPG o vídeo continua parado como hoje (sem custo de banda).

Sequência do `libwebrtc` validada na Etapa 0: `create_peer_connection` → `NativeVideoSource::new_encoded` →
`create_video_track` → `add_transceiver(SendOnly, send_encodings com max_bitrate/max_framerate)` →
`sender().set_video_encoder_backend(PreEncoded)` → `set_codec_preferences` (H.264, `profile-level-id=42e01f`
primeiro) → `create_offer` → `set_local_description` → esperar ICE → oferta. O fmtp leva
`x-livekit-video-encoder-backend=preencoded`; navegadores ignoram parâmetros desconhecidos.

## 6. Migração do LiveKit para P2P no meio da sessão

`GET /rooms/:code/mode` → `{ "mode": "livekit" | "p2p" }`. Sem ticket (só revela o modo), rate limit de 60/min por IP,
400 para código inválido e 404 se a sala não existe. Em `MEDIA_MODE=auto`, para sala fixada em `livekit`, o servidor
consulta `livekitQuotaExhausted()` usando o cache de 60 s (não ignora o cache) e, se der 429, passa a sala para `p2p`
(mesma lógica de `resolveRoomMode`, com `recheck`). Em `MEDIA_MODE` forçado devolve o modo configurado.

Cliente em sala LiveKit (web e app, via `shared/ui/roomMigration.ts`):

1. A cada 30 s consulta `/rooms/:code/mode`; se vier `p2p`, migra.
2. Em `RoomEvent.Disconnected` não iniciado pelo cliente (exceto sala encerrada, identidade duplicada e remoção), pede o
   convite de novo com `livekitFailed: true` antes de voltar para a Home. Se vier `mode: "p2p"`, migra; senão mantém o
   comportamento de sempre (volta para a Home com o aviso).
3. Migrar = conectar o `P2pRoom` com o novo convite, desconectar do LiveKit e trocar `session.room` (mantém `code` e
   `hostKey`). A sala mostra o aviso "O servidor de mídia atingiu o limite; a sala passou para conexão direta."
4. No máximo uma migração por sala; nada de migrar se o próprio cliente saiu (`leaving`) ou se já há migração em curso.
5. Quem transmitia retoma:
   - Web: o LiveKit é desconectado com `room.disconnect(false)` (não para as tracks) e o `P2pShareDock` recebe a mesma
     `MediaStream` (`session.handoff`) e chama `beginShare`. Se a track já não está `live` (queda forçada, o SDK para as
     tracks), aparece o botão "Voltar a transmitir" (`getDisplayMedia` exige gesto do usuário).
   - App Windows: o `ShareDock` percebe a troca de sala e, se havia transmissão (ou o Rust parou sozinho há menos de 30 s
     pela queda do LiveKit), chama `stop_share` e `p2p_start_share` com a mesma fonte, qualidade, modo e som, e depois
     `beginShare` (que também reaplica o Modo RPG por `p2p_set_rpg`).

