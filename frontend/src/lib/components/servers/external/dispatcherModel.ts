// Порт и проверка домена узла CDN-диспетчера (перенесены из CDNDispatcherCard).

/** Код ошибки домена; текст выбирается при показе. */
export type DomainError = '' | 'empty' | 'fqdn' | 'format' | 'duplicate';

/** Порт из listen_addr (`:9009`, `127.0.0.1:9443`); пусто — 9009 по умолчанию. */
export function dispatcherPort(listenAddr: string | undefined): string {
	const raw = listenAddr?.trim() || ':9009';
	const idx = raw.lastIndexOf(':');
	return idx >= 0 ? raw.slice(idx + 1) || '9009' : raw;
}

const FQDN = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$/;

/** Ошибка домена узла; `taken` — домены других узлов (в нижнем регистре). */
export function domainError(domain: string, taken: string[]): DomainError {
	const clean = domain.trim().toLowerCase();
	if (!clean) return 'empty';
	if (clean.includes('/') || clean.includes(':') || clean.startsWith('http')) return 'fqdn';
	if (!FQDN.test(clean)) return 'format';
	if (taken.includes(clean)) return 'duplicate';
	return '';
}
