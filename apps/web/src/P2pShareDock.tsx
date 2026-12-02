import { useEffect, useRef, useState, type JSX } from 'react';
import { AlertIcon, ScreenIcon, StopIcon, VolumeIcon, VolumeOffIcon } from '../../../shared/ui/icons';
import { StreamSource, type P2pRoom } from '../../../shared/ui/p2pRoom';
import { qualities, qualityKeys, isQualityKey, type QualityKey } from '../../../shared/ui/qualities';
import type { LocalShare } from '../../../shared/ui/roomTypes';
import { describeCaptureError, type CaptureSupport, type Notice } from './capture';
import { WebP2pSender } from './p2pShare';
import type { ShareHandoff } from './session';

type Busy = 'start' | 'stop' | null;

function mbps(bitsPerSecond: number): string {
  return (bitsPerSecond / 1_000_000).toLocaleString('pt-BR', { maximumFractionDigits: 1 });
}

/** Controles da transmissão deste navegador na sala em conexão direta (P2P): sem LiveKit, uma conexão por espectador. */
export function P2pShareDock({
  room,
  local,
  support,
  rpgActive,
  handoff
}: {
  room: P2pRoom;
  local: LocalShare;
  support: CaptureSupport;
  rpgActive: boolean;
  /** Transmissão que estava no LiveKit quando a sala migrou para P2P. */
  handoff?: ShareHandoff;
}): JSX.Element {
  const [quality, setQuality] = useState<QualityKey>('1080p30');
  const [withAudio, setWithAudio] = useState(true);
  const [busy, setBusy] = useState<Busy>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [resumePrompt, setResumePrompt] = useState(false);
  const handoffDoneRef = useRef<ShareHandoff>();
  const busyRef = useRef(false);
  const streamRef = useRef<MediaStream>();
  const senderRef = useRef<WebP2pSender>();
  const sharing = Boolean(local.video);
  const limit = room.limits;
  const effectiveBitrate = Math.min(qualities[quality].bitrate, limit.maxBitrate);

  function releaseCapture(): void {
    streamRef.current?.getTracks().forEach((track) => track.stop());
    streamRef.current = undefined;
    senderRef.current = undefined;
  }

  async function finish(message?: Notice): Promise<void> {
    await room.endShare();
    releaseCapture();
    if (message) setNotice(message);
  }

  // Modo RPG: o vídeo fica parado (sem custo de banda); o som continua como está.
  useEffect(() => {
    const video = streamRef.current?.getVideoTracks()[0];
    if (video) video.enabled = !rpgActive;
  }, [rpgActive, sharing]);

  // Sair da tela com a transmissão no ar: a captura e as conexões precisam parar.
  useEffect(() => () => {
    void room.endShare();
    streamRef.current?.getTracks().forEach((track) => track.stop());
  }, [room]);

  /** Começa a transmitir P2P com uma captura já aberta (nova, ou a que veio do LiveKit). */
  function publishStream(stream: MediaStream, fps: number, askAudio: boolean, muted = false): void {
    const video = stream.getVideoTracks()[0];
    if (!video) {
      stream.getTracks().forEach((track) => track.stop());
      throw new Error('O navegador não enviou imagem da tela.');
    }
    video.contentHint = fps >= 60 ? 'motion' : 'detail';
    const audio = stream.getAudioTracks()[0];
    streamRef.current = stream;

    const sender = new WebP2pSender(stream, {
      maxBitrate: effectiveBitrate,
      maxFramerate: fps,
      onFailed: (peerId) => room.dropViewer(peerId)
    });
    senderRef.current = sender;
    video.addEventListener('ended', () => {
      if (streamRef.current !== stream) return;
      void finish({ tone: 'info', text: 'A transmissão foi encerrada pelo navegador.' });
    });
    if (rpgActive) video.enabled = false;
    if (audio && muted) audio.enabled = false;

    room.beginShare(sender, { hasAudio: Boolean(audio), preview: new StreamSource(new MediaStream([video])) });
    if (audio && muted) room.setAudioMuted(true);
    setResumePrompt(false);
    if (askAudio && !audio) {
      setNotice({
        tone: 'warn',
        text: 'Transmitindo sem som: a fonte escolhida não enviou áudio. Para ter som, escolha uma aba (ou a tela inteira, no Windows) e marque "Compartilhar áudio" no seletor.'
      });
    }
  }

  // Sala migrou do LiveKit: retoma sozinho com a captura que veio de lá; sem ela, pede um clique (getDisplayMedia exige gesto).
  useEffect(() => {
    if (!handoff || handoffDoneRef.current === handoff) return;
    handoffDoneRef.current = handoff;
    const { video, audio } = handoff;
    if (video && video.readyState === 'live') {
      try {
        publishStream(new MediaStream(audio && audio.readyState === 'live' ? [video, audio] : [video]), handoff.fps, false, handoff.audioMuted);
        return;
      } catch (error) {
        console.warn('[PartilharTela] Não foi possível retomar a transmissão na conexão direta:', error);
        releaseCapture();
      }
    }
    setResumePrompt(true);
    setNotice({ tone: 'warn', text: 'A troca para a conexão direta interrompeu sua transmissão. Clique em "Voltar a transmitir" para continuar.' });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handoff]);

  async function start(): Promise<void> {
    if (busyRef.current || !support.ok) return;
    busyRef.current = true;
    setBusy('start');
    setNotice(null);
    const preset = qualities[quality];
    const askAudio = support.audio && withAudio;

    try {
      // Opções que o lib.dom do TypeScript ainda não conhece: mesmas do modo LiveKit.
      const options = {
        video: { width: { ideal: preset.width }, height: { ideal: preset.height }, frameRate: { ideal: preset.fps } },
        audio: askAudio ? { suppressLocalAudioPlayback: false } : false,
        systemAudio: 'include',
        selfBrowserSurface: 'exclude',
        surfaceSwitching: 'include'
      } as DisplayMediaStreamOptions;
      const stream = await navigator.mediaDevices.getDisplayMedia(options);
      publishStream(stream, preset.fps, askAudio);
    } catch (error) {
      console.warn('[PartilharTela] Falha ao compartilhar pela web (conexão direta):', error);
      releaseCapture();
      setNotice(describeCaptureError(error));
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  }

  async function stop(): Promise<void> {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy('stop');
    setNotice(null);
    try {
      await finish();
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  }

  function toggleAudio(): void {
    const track = streamRef.current?.getAudioTracks()[0];
    if (!track) return;
    const muted = !local.audioMuted;
    track.enabled = !muted;
    room.setAudioMuted(muted);
  }

  return (
    <footer className="dock" aria-label="Sua transmissão">
      {notice && (
        <p className={`notice notice-${notice.tone === 'info' ? 'plain' : notice.tone}`} role={notice.tone === 'error' ? 'alert' : 'status'}>
          <AlertIcon size={18} />
          <span>{notice.text}</span>
          <button type="button" className="btn btn-quiet" onClick={() => setNotice(null)}>Ok</button>
        </p>
      )}

      {!support.ok ? (
        <div className="dock-state">
          <AlertIcon size={18} />
          <span className="only-wide">{support.reason}</span>
          <span className="only-narrow">Daqui você assiste. Para transmitir, use um computador.</span>
        </div>
      ) : sharing ? (
        <>
          <div className="dock-state" role="status">
            <span className="dock-live" aria-hidden="true" />
            <span>
              <strong>Você está transmitindo</strong>
              {local.hasAudio ? (local.audioMuted ? ', som mutado para todos' : ', com som') : ', sem som'}
            </span>
          </div>
          <div className="dock-actions">
            {local.hasAudio && (
              <button type="button" className={`btn ${local.audioMuted ? 'btn-toggle' : ''}`} aria-pressed={local.audioMuted} onClick={toggleAudio}>
                {local.audioMuted ? <VolumeOffIcon size={18} /> : <VolumeIcon size={18} />}
                {local.audioMuted ? 'Ativar som' : 'Mutar som'}
              </button>
            )}
            <button type="button" className="btn btn-danger" onClick={() => void stop()} disabled={busy !== null} aria-busy={busy === 'stop'}>
              {busy === 'stop' ? <span className="spinner" aria-hidden="true" /> : <StopIcon size={18} />}
              Parar transmissão
            </button>
          </div>
        </>
      ) : (
        <>
          <div className="dock-state">
            {support.audio ? (
              <label className="check">
                <input type="checkbox" checked={withAudio} onChange={(event) => setWithAudio(event.target.checked)} disabled={busy !== null} />
                Incluir som da aba ou do sistema
              </label>
            ) : (
              <span>Este navegador transmite só a imagem, sem som.</span>
            )}
          </div>
          <div className="dock-settings">
            <label className="sr-only" htmlFor="web-p2p-quality">Qualidade</label>
            <select
              id="web-p2p-quality"
              className="select select-sm"
              value={quality}
              onChange={(event) => isQualityKey(event.target.value) && setQuality(event.target.value)}
              disabled={busy !== null}
            >
              {qualityKeys.map((key) => <option key={key} value={key}>{qualities[key].label}</option>)}
            </select>
          </div>
          <div className="dock-actions">
            <button type="button" className="btn btn-primary" onClick={() => void start()} disabled={busy !== null} aria-busy={busy === 'start'}>
              {busy === 'start' ? <span className="spinner" aria-hidden="true" /> : <ScreenIcon size={18} />}
              {busy === 'start' ? 'Escolha a tela no navegador…' : resumePrompt ? 'Voltar a transmitir' : 'Compartilhar minha tela'}
            </button>
          </div>
        </>
      )}
      <p className="dock-hint">
        Conexão direta (P2P): a imagem é limitada a {mbps(effectiveBitrate)} Mbps por espectador, para até {limit.maxViewers} espectadores.
      </p>
    </footer>
  );
}
