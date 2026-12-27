// Версия сборки для панели — тот же источник, что у скриптов (scripts/version.sh).
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

export const version = execFileSync('bash', [fileURLToPath(new URL('version.sh', import.meta.url))], {
	encoding: 'utf8'
}).trim();
