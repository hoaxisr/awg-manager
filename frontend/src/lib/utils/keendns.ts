// Чужие записи KeenDNS: как их показывать и сравнивать.
import type { Publications } from '$lib/api/externalAccess';

/** Имя записи целиком. */
export const foreignHost = (p: Publications, name: string) => `${name}.${p.keendns.name}`;
/** Куда ведёт запись: `адрес:порт`. */
export const upstreamAddress = (upstream: string) => upstream.replace(/^http:\/\//, '');
/** Чужие записи, ведущие на панель; `addresses` — где она слушает. Без имени KeenDNS записи не открываются. */
export const leadsToPanel = (p: Publications, addresses: string[]) =>
	p.keendns.configured ? p.foreign.filter((r) => addresses.includes(upstreamAddress(r.upstream))) : [];
/** Те из них, по которым панель открывается из интернета. */
export const opensPanel = (p: Publications, addresses: string[]) => leadsToPanel(p, addresses).filter((r) => r.public);
