// Чужие записи KeenDNS: как их показывать и сравнивать.
import type { Publications } from '$lib/api/externalAccess';

/** Имя записи целиком. */
export const foreignHost = (p: Publications, name: string) => `${name}.${p.keendns.name}`;
/** Куда ведёт запись: `адрес:порт`. */
export const upstreamAddress = (upstream: string) => upstream.replace(/^http:\/\//, '');
/** Чужие записи, ведущие на панель; `addresses` — где она слушает. */
export const leadsToPanel = (p: Publications, addresses: string[]) =>
	p.foreign.filter((r) => addresses.includes(upstreamAddress(r.upstream)));
