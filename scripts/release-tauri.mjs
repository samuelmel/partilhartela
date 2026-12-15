// Publica um release do app Tauri no GitHub com tudo que os dois updaters precisam:
//   latest.json  -> Tauri (tauri-plugin-updater)
//   latest.yml   -> Electron antigo (electron-updater); aponta para o mesmo instalador Tauri
// Uso (na raiz, depois de `tauri build` e de assinar o instalador):  node scripts/release-tauri.mjs [--dry]
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

const repo = 'samuelmel/partilhartela';
const dry = process.argv.includes('--dry');
const cargoToml = readFileSync('apps/desktop-tauri/Cargo.toml', 'utf8');
const versionMatch = cargoToml.match(/^version\s*=\s*"([^"]+)"/m);
if (!versionMatch) throw new Error('Versão não encontrada em apps/desktop-tauri/Cargo.toml');
const version = versionMatch[1];
const nsisDir = process.env.TAURI_NSIS_DIR ?? 'C:/pt-target/release/bundle/nsis';
const installer = `PartilharTela_${version}_x64-setup.exe`;

if (!existsSync(path.join(nsisDir, installer))) {
  throw new Error(`Falta ${path.join(nsisDir, installer)}. Gere o instalador NSIS antes de publicar.`);
}

const work = path.join(tmpdir(), `partilhartela-release-${version}`);
rmSync(work, { recursive: true, force: true });
mkdirSync(work, { recursive: true });
copyFileSync(path.join(nsisDir, installer), path.join(work, installer));
const sigPath = path.join(nsisDir, `${installer}.sig`);
const hasSig = existsSync(sigPath);
if (hasSig) {
  copyFileSync(sigPath, path.join(work, `${installer}.sig`));
}

writeFileSync(path.join(work, 'latest.json'), JSON.stringify({
  version,
  notes: process.env.RELEASE_NOTES ?? `PartilharTela ${version}`,
  pub_date: new Date().toISOString(),
  platforms: {
    'windows-x86_64': {
      signature: hasSig ? readFileSync(sigPath, 'utf8').trim() : '',
      url: `https://github.com/${repo}/releases/download/v${version}/${installer}`
    }
  }
}, null, 2));

// O Electron antigo lê o latest.yml do release Latest: se o novo release não tiver um, ele para de achar
// atualização. Aqui o latest.yml aponta para o instalador Tauri deste release (o Electron baixa e instala).
const installerBytes = readFileSync(path.join(nsisDir, installer));
const sha512 = createHash('sha512').update(installerBytes).digest('base64');
const installerUrl = `https://github.com/${repo}/releases/download/v${version}/${installer}`;
writeFileSync(path.join(work, 'latest.yml'), [
  `version: ${version}`,
  'files:',
  `  - url: ${installerUrl}`,
  `    sha512: ${sha512}`,
  `    size: ${installerBytes.length}`,
  `path: ${installerUrl}`,
  `sha512: ${sha512}`,
  `releaseDate: '${new Date().toISOString()}'`,
  ''
].join('\n'));

const assets = (hasSig ? [installer, `${installer}.sig`, 'latest.json', 'latest.yml'] : [installer, 'latest.json', 'latest.yml']).map((name) => path.join(work, name));
console.log(`Release v${version} com: ${assets.map((a) => path.basename(a)).join(', ')}`);
if (dry) {
  console.log(`--dry: nada foi publicado. Arquivos em ${work}`);
} else {
  execFileSync('gh', [
    'release', 'create', `v${version}`, '--repo', repo, '--target', 'master', '--latest',
    '--title', `PartilharTela ${version}`, '--notes', process.env.RELEASE_NOTES ?? `PartilharTela ${version}`, ...assets
  ], { stdio: 'inherit' });
}
