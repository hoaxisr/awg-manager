import { readFileSync } from 'node:fs';

/** `resources` и `streams` манифеста модуля — то, с чем сверяется его `resources.ts`. */
export function manifestKeys(module: string): Set<string> {
	const path = new URL(`../../../../rust/crates/awgm-mod-${module}/manifest.json`, import.meta.url);
	const manifest = JSON.parse(readFileSync(path, 'utf-8')) as { resources: string[]; streams: string[] };
	return new Set([...manifest.resources, ...manifest.streams]);
}
