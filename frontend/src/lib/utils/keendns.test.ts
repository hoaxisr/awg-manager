import { expect, it } from 'vitest';
import { routerUrl } from './keendns';

// Мутации: вести на имя панели; принять чужое имя с тем же окончанием.
it.each([
	['192.168.1.1', 'home.keenetic.pro', 'http://192.168.1.1/'],
	['my.keenetic.net', undefined, 'http://my.keenetic.net/'],
	['awgm.home.keenetic.pro', 'home.keenetic.pro', 'https://home.keenetic.pro/'],
	['myhome.keenetic.pro', 'home.keenetic.pro', 'http://myhome.keenetic.pro/'],
])('router at %s, KeenDNS %s: %s', (host, name, url) => expect(routerUrl(host, name)).toBe(url));
