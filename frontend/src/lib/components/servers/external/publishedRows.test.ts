// Строки «Опубликовано в интернете»: точки входа VLESS всех схем и адреса
// Telegram; состояние — из «включено» и «сервер запущен»; итог проверки — рядом.
import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import type { VerificationReport } from '$lib/types/serverWizard';
import { EXTERNAL_ACCESS_LABELS } from '../external-access/connectionLabels';
import { endpointSchemeLabel } from '../xrayEndpointModel';
import { config, ep, reality, status } from '../vless/vlessFixtures.test-util';
import { tgConfig, tgStatus } from '../telegram/tgFixtures.test-util';
import { buildPublishedRows, type PublishedInput } from './publishedRows';

const report = (overall_status: VerificationReport['overall_status']) =>
	({ overall_status, checked_at: '2026-12-20T10:00:00Z', checks: [] }) as unknown as VerificationReport;

function input(over: Partial<PublishedInput> = {}): PublishedInput {
	return {
		xrayStatus: status({ running: true, pid: 42 }),
		xrayConfig: config({
			endpoints: [
				ep({ id: 'pub', public_domain: 'vless.home.keenetic.pro' }),
				ep({ id: 'cloud', origin_type: 'cloud_address', public_domain: 'vless.home.keenetic.cloud' }),
				ep({ id: 'cdn', connection_way: 'external_https', public_domain: 'cdn.example.com', enabled: false }),
			],
		}),
		reality: reality(),
		tgStatus: tgStatus(),
		tgConfig: tgConfig(),
		verification: { xray: null, tgwebproxy: null },
		...over,
	};
}

describe('buildPublishedRows', () => {
	it('VLESS: точки входа трёх схем и Reality, адрес host:port, способ — схема', () => {
		const rows = buildPublishedRows(input({ tgStatus: null, tgConfig: null }));
		expect(rows.map((r) => [r.key, r.address, r.service, r.method])).toEqual([
			['vless:pub', 'vless.home.keenetic.pro:443', 'vless', endpointSchemeLabel('keendns_public')],
			['vless:cloud', 'vless.home.keenetic.cloud:443', 'vless', endpointSchemeLabel('keendns_cloud')],
			['vless:cdn', 'cdn.example.com:443', 'vless', endpointSchemeLabel('cdn')],
			['vless:reality', '91.144.142.72:2053', 'vless', endpointSchemeLabel('reality')],
		]);
		expect(rows[0].target).toEqual({ kind: 'vless', endpoint: { kind: 'endpoint', endpoint: input().xrayConfig!.endpoints![0] } });
		expect(rows[3].target).toEqual({ kind: 'vless', endpoint: { kind: 'reality' } });
	});

	it('Telegram: MTProto и Web по сценарию, без удаления', () => {
		const rows = buildPublishedRows(input({ xrayStatus: null, xrayConfig: null }));
		expect(rows.map((r) => [r.key, r.address, r.service, r.method, r.deletable])).toEqual([
			['tg:mtproto', 'tg.example.com:8443', 'telegram', EXTERNAL_ACCESS_LABELS.telegramMtproto, false],
			['tg:web:ep-1', 'tg.example.com', 'telegram', EXTERNAL_ACCESS_LABELS.telegramWeb, false],
		]);
		expect(rows.every((r) => r.target.kind === 'telegram')).toBe(true);

		const direct = buildPublishedRows(input({ xrayStatus: null, tgConfig: tgConfig({ scenario: 'direct_fake_tls' }) }));
		expect(direct.map((r) => r.key)).toEqual(['tg:mtproto']);
		const web = buildPublishedRows(input({ xrayStatus: null, tgConfig: tgConfig({ scenario: 'cdn_http' }) }));
		expect(web.map((r) => r.key)).toEqual(['tg:web:ep-1']);
	});

	it('состояние: выключена — off; включена и сервер запущен — ok; включена, а не работает — warn', () => {
		const st = (i: PublishedInput) => Object.fromEntries(buildPublishedRows(i).map((r) => [r.key, r.state]));
		expect(st(input())).toMatchObject({ 'vless:pub': 'ok', 'vless:cdn': 'off', 'vless:reality': 'ok', 'tg:mtproto': 'ok' });
		// xray включён, но не запущен — работать должен, а не работает.
		expect(st(input({ xrayStatus: status({ running: false }) }))).toMatchObject({ 'vless:pub': 'warn', 'vless:cdn': 'off' });
		// Сервер выключен пользователем — строки выключены, а не «сломаны».
		expect(st(input({ xrayStatus: status({ running: false }), xrayConfig: config({ enabled: false }) }))).toMatchObject({ 'vless:ep-pub': 'off' });
		expect(st(input({ reality: reality({ enabled: false }) }))).toMatchObject({ 'vless:reality': 'off' });
		expect(st(input({ reality: reality({}, { runtime: { running: false, active_conns: 0 } }) }))).toMatchObject({ 'vless:reality': 'warn' });
		expect(st(input({ tgStatus: tgStatus({ direct_online: false, webproxy_online: true }) }))).toMatchObject({ 'tg:mtproto': 'warn', 'tg:web:ep-1': 'ok' });
		expect(st(input({ tgConfig: tgConfig({ enabled: false }), tgStatus: tgStatus({ running: false, direct_online: false, webproxy_online: false }) }))).toMatchObject({ 'tg:mtproto': 'off', 'tg:web:ep-1': 'off' });
	});

	// Статус «running» — демон XHTTP ИЛИ Reality; точкам XHTTP нужен демон (pid).
	it('работает только Reality — точки XHTTP не «работают», Reality — да', () => {
		const st = Object.fromEntries(
			buildPublishedRows(input({ xrayStatus: status({ running: true, pid: 0 }) })).map((r) => [r.key, r.state]),
		);
		expect(st).toMatchObject({ 'vless:pub': 'warn', 'vless:reality': 'ok' });
	});

	it('итог последней проверки — у строк своего сервиса, без проверки — null', () => {
		const rows = buildPublishedRows(input({ verification: { xray: report('warning'), tgwebproxy: null } }));
		expect(rows.find((r) => r.key === 'vless:pub')?.check).toBe('warning');
		expect(rows.find((r) => r.key === 'tg:mtproto')?.check).toBeNull();
	});

	it('удалять можно только точки VLESS, и не последнюю включённую', () => {
		const rows = buildPublishedRows(input());
		expect(rows.filter((r) => r.deletable).map((r) => r.key)).toEqual(['vless:pub', 'vless:cloud', 'vless:cdn', 'vless:reality']);
		const one = buildPublishedRows(input({ xrayConfig: config({ endpoints: [ep()] }), reality: reality({ enabled: false, public_key: '' }) }));
		expect(one.find((r) => r.key === 'vless:ep-pub')?.deletable).toBe(false);
	});

	it('сервис не установлен или не загружен — его строк нет', () => {
		expect(buildPublishedRows(input({ xrayStatus: status({ installed: false }), tgStatus: null }))).toEqual([]);
		expect(buildPublishedRows(input({ xrayConfig: null, tgConfig: null }))).toEqual([]);
	});

	it('адрес Reality неизвестен — null, а не текст-заглушка', () => {
		const rows = buildPublishedRows(input({ reality: reality({ public_host: '' }, { network: undefined }), tgStatus: null }));
		expect(rows.find((r) => r.key === 'vless:reality')?.address).toBeNull();
		expect(m.servers_xray_address_unknown()).toBeTruthy();
	});
});
