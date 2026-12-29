// Имена KeenDNS: чужие записи — как их показывать и сравнивать; где открыт сам роутер.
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

/**
 * Веб-интерфейс роутера для того, кто открыл панель на `host`: в домашней сети — тот же адрес, через KeenDNS — основное
 * имя `keendns` (у панели своё, перед ним). Свой порт веб-интерфейса, если его меняли, отсюда не узнать.
 */
export const routerUrl = (host: string, keendns?: string) =>
	keendns && host.endsWith(`.${keendns}`) ? `https://${keendns}/` : `http://${host}/`;
