import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync } from 'node:fs';
import { resolve } from 'node:path';

const release = process.argv.includes('--release');
const root = resolve(import.meta.dirname, '../../..');
const triple = execFileSync('rustc', ['-vV'], { encoding: 'utf8' }).match(/^host: (.+)$/m)?.[1];
if (!triple) throw new Error('Cannot determine Rust target triple');
const targetDir = resolve(root, 'target', 'desktop-sidecar');
execFileSync('cargo', ['build', '-p', 'meituan-cli', '--target-dir', targetDir, ...(release ? ['--release'] : [])], { cwd: root, stdio: 'inherit' });
const suffix = process.platform === 'win32' ? '.exe' : '';
const source = resolve(targetDir, release ? 'release' : 'debug', `agent-meituan${suffix}`);
const destination = resolve(import.meta.dirname, '..', 'src-tauri', 'binaries', `agent-meituan-${triple}${suffix}`);
mkdirSync(resolve(import.meta.dirname, '..', 'src-tauri', 'binaries'), { recursive: true });
copyFileSync(source, destination);
console.log(`Sidecar: ${destination}`);
