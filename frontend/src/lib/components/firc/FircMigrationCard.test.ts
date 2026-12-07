import { afterEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { formatTime } from '$lib/utils/format';
import type { FircMigrationReport, FircMigrationStatus } from '$lib/types/firc';
import FircMigrationCard from './FircMigrationCard.svelte';

afterEach(cleanup);

const emptyReport: FircMigrationReport = {
	droppedTunnels: null,
	droppedSources: null,
	droppedGroups: null,
	droppedLists: null,
	droppedUplinks: null,
	lostGroupChecks: null,
	lostFilterExclude: null,
	lostFilters: null,
	lostProxyGroups: null,
	linkAdded: null,
	serversNotFound: null,
	lostGlobal: false,
	lostRouterTraffic: false,
	groupsUsingDroppedTunnels: null,
	listsConverted: 0,
	vlessServerToDirect: false,
};

const mig = (over: Partial<FircMigrationStatus>): FircMigrationStatus => ({
	phase: 'plan',
	running: false,
	attempts: 0,
	copyDeleted: false,
	dismissed: false,
	report: emptyReport,
	copiesDir: '/opt/etc/awg-manager/firc-migration',
	...over,
});

function show(migration: FircMigrationStatus) {
	const onaction = vi.fn();
	render(FircMigrationCard, { props: { migration, onaction } });
	return onaction;
}

describe('карточка переезда на пакет firc', () => {
	it('ожидание репозитория: причина, время следующей попытки, «Повторить»; «Переехать» нет', async () => {
		const next = '2026-12-02T20:15:00Z';
		const onaction = show(mig({ phase: 'fetch', error: 'opkg download: нет сети', attempts: 2, nextAttempt: next }));
		expect(screen.getByText(m.firc_mig_waiting_repo())).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_reason({ error: 'opkg download: нет сети' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_next_attempt({ time: formatTime(next) }))).toBeInTheDocument();
		const buttons = screen.getAllByRole('button').map((b) => b.textContent?.trim());
		expect(buttons).toEqual([m.firc_mig_retry()]);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_mig_retry() }));
		expect(onaction).toHaveBeenCalledWith('retry');
	});

	it('идёт шаг: название шага, кнопки заблокированы', () => {
		show(mig({ phase: 'copy', running: true, error: 'прошлая ошибка' }));
		expect(screen.getByText(m.firc_mig_running({ step: m.firc_mig_step_copy() }))).toBeInTheDocument();
		for (const b of screen.getAllByRole('button')) expect(b).toBeDisabled();
	});

	it('туннели и источники снятых протоколов — поимённо, с протоколом', () => {
		show(mig({
			report: {
				...emptyReport,
				droppedTunnels: [{ name: 'Old SS', why: 'no supported sources' }],
				droppedSources: [
					{ name: 'Work', why: 'trojan' },
					{ name: 'Work', why: 'disabled' },
				],
				groupsUsingDroppedTunnels: [{ name: 'Video', why: 'tun9' }],
			},
		}));
		expect(screen.getByText(m.firc_mig_dropped_tunnel({ name: 'Old SS' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_dropped_source_proto({ name: 'Work', proto: 'trojan' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_dropped_source_disabled({ name: 'Work' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_group_uses_dropped({ name: 'Video', device: 'tun9' }))).toBeInTheDocument();
	});

	it('все списки отчёта, включая фильтры, аплинки, списки, VLESS и сервер FreeTURN', () => {
		show(mig({
			report: {
				...emptyReport,
				lostFilters: ['T1'],
				droppedUplinks: [{ name: 'T2', why: 'gone' }],
				droppedLists: [{ name: 'G1', why: 'no url' }],
				serversNotFound: ['freeturn_server'],
				vlessServerToDirect: true,
				lostGlobal: true,
			},
		}));
		expect(screen.getByText(m.firc_mig_lost_filters({ names: 'T1' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_dropped_uplink({ name: 'T2', id: 'gone' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_dropped_list_nourl({ name: 'G1' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_servers_not_found({ names: m.firc_mig_srv_freeturn() }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_vless_direct())).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_lost_global())).toBeInTheDocument();
	});

	it('не завершён после cutover: шаг, причина, «Повторить»', async () => {
		const onaction = show(mig({ phase: 'install', error: 'opkg install: сбой', attempts: 1, nextAttempt: '2026-12-02T20:15:00Z', stamp: 's' }));
		expect(screen.getByText(m.firc_mig_failed_step({ step: m.firc_mig_step_install() }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_reason({ error: 'opkg install: сбой' }))).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_mig_retry() }));
		expect(onaction).toHaveBeenCalledWith('retry');
	});

	it('отчёт: «Удалить копию» спрашивает подтверждение, «Понятно» закрывает', async () => {
		const onaction = show(mig({ phase: 'done', stamp: 's', copyPath: '/opt/etc/awg-manager/firc-migration/s', copies: ['s'] }));
		expect(screen.getByText(m.firc_mig_done_title())).toBeInTheDocument();
		// N4-6: копия журнала — одной строкой списка, без повтора в copyLine.
		expect(screen.queryByText(m.firc_mig_copy_at({ path: '/opt/etc/awg-manager/firc-migration/s' }))).not.toBeInTheDocument();
		expect(screen.getAllByText(/firc-migration\/s$/)).toHaveLength(1);
		expect(screen.queryByRole('button', { name: m.firc_mig_retry() })).not.toBeInTheDocument();

		await fireEvent.click(screen.getByRole('button', { name: m.firc_mig_delete_copy() }));
		expect(onaction).not.toHaveBeenCalled();
		expect(screen.getByText(m.firc_mig_delete_copy_confirm())).toBeInTheDocument();
		const confirm = screen.getAllByRole('button', { name: m.firc_mig_delete_copy() }).at(-1)!;
		await fireEvent.click(confirm);
		expect(onaction).toHaveBeenCalledWith('delete-copy', 's');

		await fireEvent.click(screen.getByRole('button', { name: m.firc_mig_dismiss() }));
		expect(onaction).toHaveBeenCalledWith('dismiss');
	});

	// R3-3: все копии каталога, у каждой своя кнопка; копию, нужную
	// незаконченному переезду, удалить нельзя.
	it('все копии каталога, кроме нужной переезду, удаляются по одной', async () => {
		const onaction = show(mig({ phase: 'install', error: 'сбой', stamp: 'new', copies: ['old', 'new'] }));
		expect(screen.getByText('/opt/etc/awg-manager/firc-migration/old')).toBeInTheDocument();
		expect(screen.getByText('/opt/etc/awg-manager/firc-migration/new')).toBeInTheDocument();
		const del = screen.getAllByRole('button', { name: m.firc_mig_delete_copy() });
		expect(del).toHaveLength(1);
		await fireEvent.click(del[0]);
		await fireEvent.click(screen.getAllByRole('button', { name: m.firc_mig_delete_copy() }).at(-1)!);
		expect(onaction).toHaveBeenCalledWith('delete-copy', 'old');
	});

	it('после удаления копии кнопки удаления нет', () => {
		show(mig({ phase: 'done', stamp: 's', copyPath: '/x', copyDeleted: true }));
		expect(screen.queryByRole('button', { name: m.firc_mig_delete_copy() })).not.toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_copy_deleted())).toBeInTheDocument();
	});

	it('список копий не прочитан — путь копии журнала строкой', () => {
		show(mig({ phase: 'done', stamp: 's', copyPath: '/opt/etc/awg-manager/firc-migration/s' }));
		expect(screen.getByText(m.firc_mig_copy_at({ path: '/opt/etc/awg-manager/firc-migration/s' }))).toBeInTheDocument();
	});

	// N5-1, вариант A: legacy по одним файлам ждёт кнопки — «Перенести
	// настройки» вместо «Повторить», текст объясняет, что будет.
	it('ждёт «Перенести настройки»: кнопка и объяснение, без «Повторить»', async () => {
		const onaction = show(mig({ phase: 'plan', awaitingStart: true }));
		expect(screen.getByText(m.firc_mig_await_start())).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: m.firc_mig_retry() })).not.toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_mig_start() }));
		expect(onaction).toHaveBeenCalledWith('start');
	});

	// Н6-1: ошибка плана в ожидании кнопки — причина и отсылка к «Перенести
	// настройки», без «Повторить».
	it('ожидание кнопки с ошибкой плана: текст про «Перенести настройки»', () => {
		show(mig({ phase: 'plan', awaitingStart: true, error: 'awgm-ext.json: битый' }));
		expect(screen.getByText(m.firc_mig_reason({ error: 'awgm-ext.json: битый' }))).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_needs_start())).toBeInTheDocument();
		expect(screen.queryByText(m.firc_mig_needs_retry())).not.toBeInTheDocument();
	});

	it('переезд идёт сам — кнопки «Перенести настройки» нет', () => {
		show(mig({ phase: 'fetch', error: 'нет сети' }));
		expect(screen.queryByRole('button', { name: m.firc_mig_start() })).not.toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.firc_mig_retry() })).toBeInTheDocument();
	});

	it('до копии — каталог копий из статуса', () => {
		show(mig({ phase: 'fetch', copiesDir: '/data/copies' }));
		expect(screen.getByText(m.firc_mig_copy_will({ path: '/data/copies' }))).toBeInTheDocument();
	});

	it('ненайденные серверы — по-человечески, неизвестные как есть', () => {
		show(mig({ report: { ...emptyReport, serversNotFound: ['awg_server', 'managed:Wireguard3', 'wg:Wireguard9', 'wdtt_server', 'vless_xhttp_server', 'keenetic_wg', 'strange'] } }));
		const names = [
			m.firc_mig_srv_awg(),
			m.firc_mig_srv_managed({ name: 'Wireguard3' }),
			m.firc_mig_srv_wg({ name: 'Wireguard9' }),
			m.firc_mig_srv_wdtt(),
			m.firc_mig_srv_vless(),
			m.firc_mig_srv_keenetic(),
			'strange',
		].join(', ');
		expect(screen.getByText(m.firc_mig_servers_not_found({ names }))).toBeInTheDocument();
	});

	it('Global — одной строкой, даже если он и в droppedGroups', () => {
		show(mig({ report: { ...emptyReport, lostGlobal: true, droppedGroups: [{ name: 'Global', why: 'global' }] } }));
		expect(screen.getByText(m.firc_mig_lost_global())).toBeInTheDocument();
		expect(screen.queryByText(m.firc_mig_dropped_group({ name: 'Global' }))).not.toBeInTheDocument();
	});

	it('план — в будущем времени, готовый отчёт — в прошедшем', () => {
		show(mig({ phase: 'fetch' }));
		expect(screen.getByText(m.firc_mig_moves_title())).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_lost_title())).toBeInTheDocument();
		cleanup();
		show(mig({ phase: 'done', stamp: 's', copyPath: '/c/s' }));
		expect(screen.getByText(m.firc_mig_moved_title())).toBeInTheDocument();
		expect(screen.getByText(m.firc_mig_lost_done_title())).toBeInTheDocument();
		expect(screen.queryByText(m.firc_mig_moves_title())).not.toBeInTheDocument();
	});
});

