import { copyFileSync } from 'node:fs';
import { resolve } from 'node:path';

const root = resolve(import.meta.dirname, '../../..');
const suffix = process.platform === 'win32' ? '.exe' : '';
const source = resolve(root, 'target', 'desktop-sidecar', 'release', `agent-meituan${suffix}`);
const destination = resolve(root, 'target', 'release', `agent-meituan${suffix}`);
copyFileSync(source, destination);
console.log(`CLI beside desktop executable: ${destination}`);
