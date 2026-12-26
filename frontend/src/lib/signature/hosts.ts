// Имена, зашиваемые в сигнатуру, и проверка своего домена.

import { randomInt } from './wire';

export const MAX_DOMAIN_LENGTH = 128;
export const MAX_DOMAIN_LIST = 64;

export class SignatureDomainError extends Error {
	constructor(readonly domain: string) {
		super(`invalid signature domain: ${JSON.stringify(domain)}`);
		this.name = 'SignatureDomainError';
	}
}

export const RU_WHITELIST_POOL = [
	'gosuslugi.ru', 'esia.gosuslugi.ru', 'vk.com', 'yandex.ru', 'ya.ru',
	'sberbank.ru', 'online.sberbank.ru', 'tbank.ru', 'vtb.ru', 'alfabank.ru',
	'gazprombank.ru', 'ozon.ru', 'wildberries.ru', 'mail.ru', 'dzen.ru',
	'rutube.ru', 'kinopoisk.ru', 'avito.ru', '2gis.ru', 'mos.ru',
	'nalog.ru', 'rbc.ru', 'ria.ru', 'lenta.ru', 'kp.ru',
	'hh.ru', 'habr.com', 'pikabu.ru', 'ok.ru', 'rustore.ru',
	'ivi.ru', 'okko.tv', 'mts.ru', 'megafon.ru', 'beeline.ru', 'rostelecom.ru',
];

export const CDN_POOL = [
	'cloudflare.com', 'cloudfront.net', 'fastly.net', 'global.fastly.net',
	'akamaiedge.net', 'akamaihd.net', 'cdn.jsdelivr.net', 'unpkg.com',
	'msedge.net', 'azureedge.net', 'apple.com', 'icloud.com',
	'cdn-apple.com', 'mzstatic.com', 'github.com', 'raw.githubusercontent.com',
	'google.com', 'googleapis.com', 'bunny.net', 'b-cdn.net',
	'gcore.com', 'cdn77.com',
];

// Веб-хосты для SNI/QNAME/realm, порядок = вес: чем выше, тем чаще (дубли —
// тоже вес). Таблицы дословно из прежнего генератора; первые 108 записей —
// DOMAIN_POOL из payloadGen (MIT).
export const HOST_POOL = [
	'google.com', 'amazon.com', 'reddit.com', 'github.com', 'mozilla.org', 'microsoft.com',
	'apple.com', 'cloudflare.com', 'bing.com', 'adobe.com', 'stackoverflow.com', 'office.com',
	'dropbox.com', 'zoom.us', 'spotify.com', 'imdb.com', 'wikipedia.org', 'yandex.ru',
	'ozon.ru', 'vk.com', 'google.com', 'gismeteo.ru', 'mail.ru', 'kinopoisk.ru',
	'pinterest.com', 'dzen.ru', 'rutube.ru', 'gdz.ru', 'apple.com', 'rbc.ru',
	'wildberries.ru', 'asna.ru', 'ya.ru', 'vidal.ru', 'banki.ru', 'sberbank.ru',
	'ria.ru', 'tbank.ru', 'championat.com', 'fandom.com', 'rambler.ru', 'kp.ru',
	'dns-shop.ru', 'russianfood.com', 'eapteka.ru', 'chatgpt.com', 'avito.ru', '2gis.ru',
	'cbr.ru', 'ivi.ru', 'gosuslugi.ru', 'pozdravok.com', 'microsoft.com', 'kino-teatr.ru',
	'consultant.ru', 'lenta.ru', 'auto.ru', 'smclinic.ru', 'steampowered.com', 'funpay.com',
	'rustore.ru', 'okko.tv', 'domclick.ru', 'sports.ru', 'cian.ru', 'drom.ru',
	'investing.com', 'gastronom.ru', '24smi.org', 'sravni.ru', 'iamcook.ru', 'vseinstrumenti.ru',
	'planetazdorovo.ru', 'wiktionary.org', 'soccer365.ru', 'aviasales.ru', 'sovcombank.ru', 'irecommend.ru',
	'sportbox.ru', 'freepik.com', 'gemotest.ru', 'invitro.ru', 'github.com', 'tutu.ru',
	'skysmart.ru', 'vtb.ru', 'goldapple.ru', 'ok.ru', 'kareliameteo.ru', 'pikabu.ru',
	'deepl.com', 'meteoinfo.ru', 'tripadvisor.ru', 'iz.ru', 'megapteka.ru', 'apteka.ru',
	'reverso.net', 'hh.ru', 'primpogoda.ru', 'habr.com', 'gdz-raketa.ru', 'uchi.ru',
	'lamoda.ru', 'deti-online.com', 'promokodi.net', 'gorzdrav.org', 'uiscom.ru', 'primbank.ru',

	'yandex.net', 'yastatic.net', 's3.yandex.net', 'storage.yandexcloud.net', 'cloud.yandex.ru', 'music.yandex.ru',
	'mycdn.me', 'vk-cdn.net', 'userapi.com', 'imgsmail.ru', 'cdn.mail.ru', 'cdn1.ozone.ru',
	'wbstatic.net', 'rt.ru', 'sber.ru', 'sbp.ru', 'raiffeisen.ru', 'alfabank.ru',
	'gazprombank.ru', 'rosbank.ru', 'kaspersky.ru', 'kaspersky.com', 'drweb.ru', 'selectel.ru',
	'selectel.com', 'timeweb.cloud', 'timeweb.com', 'reg.ru', 'beget.com', 'mchost.ru',
	'nic.ru', 'dataline.ru', 'mts.ru', 'beeline.ru', 'megafon.ru', 'rostelecom.ru',
	'tele2.ru', 'mvideo.ru', 'eldorado.ru', 'citilink.ru', 'sportmaster.ru', 'detmir.ru',
	'sbermegamarket.ru', 'mos.ru', 'nalog.ru', 'pfr.gov.ru', 'roscosmos.ru', 'premier.one',
	'more.tv', '1tv.ru', 'ntv.ru', 'russia.tv', 'tass.ru', 'gazeta.ru',
	'superjob.ru', 'livejournal.com', 'gcore.com', 'api.gcore.com', 'cdn.gcore.com', 'g.gcdn.co',
	'gcdn.co', 'bunny.net', 'b-cdn.net', 'storage.bunnycdn.com', 'cdn77.com', 'rsc.cdn77.org',
	'fastly.net', 'a.ssl.fastly.net', 'global.fastly.net', 'fastlylabs.com', 'a248.e.akamai.net', 'akamaiedge.net',
	'akamaihd.net', 'akamaistream.net', 'edgekey.net', 'akam.net', 'cloudfront.net', 'd1.awsstatic.com',
	'd2.awsstatic.com', 's3.amazonaws.com', 'msedge.net', 'cdn.office.net', 'azureedge.net', 'azure.microsoft.com',
	'live.com', 'outlook.com', 'hotmail.com', 'xbox.com', 'xboxlive.com', 'onedrive.live.com',
	'trafficmanager.net', 'icloud.com', 'cdn-apple.com', 'mzstatic.com', 'appleid.apple.com', 'limelight.com',
	'llnwd.net', 'edg.io', 'highwinds.com', 'stackpathdns.com', 'cachefly.net', 'imperva.com',
	'objects.githubusercontent.com', 'raw.githubusercontent.com', 'codeload.github.com', 'github.githubassets.com', 'avatars.githubusercontent.com', 'releases.githubusercontent.com',
	'gitlab.com', 'cdn.jsdelivr.net', 'unpkg.com', 'registry.npmjs.org', 'pypi.org', 'files.pythonhosted.org',
	'archive.ubuntu.com', 'security.ubuntu.com', 'deb.debian.org', 'steamstatic.com', 'steamcontent.com', 'epicgames.com',
	'ea.com', 'battle.net', 'blizzard.com', 'ubisoft.com', 'riotgames.com', 'leagueoflegends.com',
	'scdn.co', 'heads-ak.spotify.com', 'jtvnw.net', 'twitchsvc.net', 'upload.wikimedia.org', 'wikimedia.org',
	'wikidata.org', 'hetzner.com', 'hetzner.de', 'hetzner.cloud', 'your-server.de', 'ovhcloud.com',
	'ovh.net', 'ovh.com', 'digitalocean.com', 'dropboxstatic.com', 'dropboxapi.com', 'notion.so',
	'notionusercontent.com', 'valve.net', 'linode.com', 'tencentcs.com', 'tencent.com', 'myqcloud.com',
	'qpic.cn', 'alicdn.com', 'aliyuncs.com', 'alibabacloud.com', 'huaweicloud.com', 'hwcdn.net',
	'baidu.com', 'bdstatic.com', 'bceloss.com', 'ren.tv', 'tvc.ru', '5-tv.ru',
	'online.sberbank.ru', 'vtb24.ru', 'otkritie.ru', 'rshb.ru', 'pochtabank.ru', 'bspb.ru',
	'drweb.com', 'esia.gosuslugi.ru', 'epgu.gosuslugi.ru', 'spaceweb.ru', 'sweb.ru', 'ihc.ru',
	'fastvps.ru', 'letoile.ru', 'technopark.ru', 'nix.ru', 'aliexpress.ru', 'joom.com',
	'kommersant.ru', 'rabota.ru', 'rg.ru', 'mk.ru', 'izvestia.ru', 'vedomosti.ru',
	'maps.yandex.ru', 'matchtv.ru', 'vc.ru', 'spark.ru', 'ruvds.com', 'vdsina.ru',
	'gcorelabs.com', 'aws.amazon.com', 'incapsula.com', 'sucuri.net', 'bitbucket.org', 'packages.ubuntu.com',
	'ftp.debian.org', 'launchpad.net', 'snapcraft.io', 'alpinelinux.org', 'archlinux.org', 'centos.org',
	'fedoraproject.org', 'steamcdn-a.akamaihd.net', 'store.steampowered.com', 'commons.wikimedia.org', 'gra-g1.ovh.net', 'do.co',
	'vultr.com', 'zmtr.cn', 'docker.com', 'hub.docker.com', 'registry-1.docker.io', 'quay.io',
	'ghcr.io', 'jetbrains.com', 'plugins.jetbrains.com', 'download.jetbrains.com',
];

/** Выбор, взвешенный по рангу: вес i-й позиции = длина − i. */
export function pickHost(): string {
	const n = HOST_POOL.length;
	let roll = randomInt((n * (n + 1)) / 2);
	let i = 0;
	while ((roll -= n - i) >= 0) i++;
	return HOST_POOL[i];
}

/** Отрезает http(s)://, путь, порт и завершающую точку; всё прочее, что не имя, — отказ. */
export function validateDomain(raw: string): string {
	const d = raw
		.trim()
		.replace(/^https:\/\//, '')
		.replace(/^http:\/\//, '')
		.split('/')[0]
		.replace(/^([^:]*):[^:]*$/, '$1')
		.replace(/\.$/, '')
		.toLowerCase();
	const labels = d.split('.');
	const tld = labels[labels.length - 1];
	const ok =
		d.length <= MAX_DOMAIN_LENGTH &&
		labels.length >= 2 &&
		labels.every((l) => /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(l)) &&
		tld.length >= 2 &&
		/[a-z]/.test(tld);
	if (!ok) throw new SignatureDomainError(raw);
	return d;
}

/** Домены через запятую, точку с запятой, пробел или перенос строки, без повторов. */
export function parseDomainList(raw: string): string[] {
	const items = raw.split(/[,; \t\n\r]+/).filter(Boolean);
	const out = [...new Set(items.map(validateDomain))];
	if (out.length > MAX_DOMAIN_LIST) throw new SignatureDomainError(raw);
	return out;
}
