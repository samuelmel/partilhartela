import { waitIceComplete, type P2pIceServer, type P2pSender } from '../../../shared/ui/p2pRoom';

/** Coloca o H.264 (profile-level-id 42e01f primeiro) na frente; os outros codecs ficam de reserva. */
function preferH264(transceiver: RTCRtpTransceiver): void {
  const capabilities = RTCRtpSender.getCapabilities('video');
  if (!capabilities || typeof transceiver.setCodecPreferences !== 'function') return;
  const h264 = capabilities.codecs.filter((codec) => codec.mimeType.toLowerCase() === 'video/h264');
  if (h264.length === 0) return;
  const rank = (codec: RTCRtpCodec): number => (codec.sdpFmtpLine?.includes('profile-level-id=42e01f') ? 0 : 1);
  const ordered = [...h264].sort((a, b) => rank(a) - rank(b));
  const others = capabilities.codecs.filter((codec) => codec.mimeType.toLowerCase() !== 'video/h264');
  try {
    transceiver.setCodecPreferences([...ordered, ...others]);
  } catch (error) {
    console.warn('[PartilharTela] Não foi possível preferir H.264 na conexão direta:', error);
  }
}

/** Transmissor P2P do navegador: uma RTCPeerConnection de ida por espectador, todas com a mesma captura. */
export class WebP2pSender implements P2pSender {
  private readonly connections = new Map<string, RTCPeerConnection>();

  constructor(
    private readonly stream: MediaStream,
    private readonly options: { maxBitrate: number; maxFramerate: number; onFailed: (peerId: string) => void }
  ) {}

  async addViewer(peerId: string, iceServers: P2pIceServer[]): Promise<string> {
    await this.removeViewer(peerId);
    const pc = new RTCPeerConnection({ iceServers });
    this.connections.set(peerId, pc);
    pc.addEventListener('connectionstatechange', () => {
      if (pc.connectionState === 'failed' && this.connections.get(peerId) === pc) this.options.onFailed(peerId);
    });

    const video = this.stream.getVideoTracks()[0];
    if (video) {
      const transceiver = pc.addTransceiver(video, {
        direction: 'sendonly',
        streams: [this.stream],
        sendEncodings: [{ maxBitrate: this.options.maxBitrate, maxFramerate: this.options.maxFramerate }]
      });
      preferH264(transceiver);
    }
    const audio = this.stream.getAudioTracks()[0];
    if (audio) pc.addTransceiver(audio, { direction: 'sendonly', streams: [this.stream] });

    await pc.setLocalDescription(await pc.createOffer());
    await waitIceComplete(pc);
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error('Não foi possível preparar a conexão direta com o espectador.');
    return sdp;
  }

  async acceptAnswer(peerId: string, sdp: string): Promise<void> {
    const pc = this.connections.get(peerId);
    if (!pc) return;
    await pc.setRemoteDescription({ type: 'answer', sdp });
  }

  removeViewer(peerId: string): void {
    const pc = this.connections.get(peerId);
    if (!pc) return;
    this.connections.delete(peerId);
    pc.close();
  }

  stop(): void {
    for (const id of [...this.connections.keys()]) this.removeViewer(id);
  }
}
