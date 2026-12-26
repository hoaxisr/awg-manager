// Действия над управляемым туннелем, одинаковые на «Обзоре», в списке, в
// карточке и на «Новом туннеле»: вызов, уведомление с именем, причина отказа.
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { tunnels } from '$lib/stores/legacyTunnels';
import type { AWGTunnel, ImportConfRequest, TunnelReferencedError } from '$lib/types';
import { notifyFailure } from './failure';
import { isTunnelOn } from './tunnelStatus';

interface Named {
	id: string;
	name: string;
}

export async function startTunnel({ id, name }: Named): Promise<boolean> {
	try {
		await tunnels.start(id);
		notifications.success(m.tunnels_started_toast({ name }));
		return true;
	} catch (e) {
		notifyFailure((reason) => m.tunnels_start_failed({ name, reason }), e);
		return false;
	}
}

export async function stopTunnel({ id, name }: Named): Promise<boolean> {
	try {
		await tunnels.stop(id);
		notifications.success(m.tunnels_stopped_toast({ name }));
		return true;
	} catch (e) {
		notifyFailure((reason) => m.tunnels_stop_failed({ name, reason }), e);
		return false;
	}
}

/** Переключатель: needs_start — «не включён», клик запускает. */
export function toggleTunnel(t: Named & { status: string }): Promise<boolean> {
	return isTunnelOn(t.status) ? stopTunnel(t) : startTunnel(t);
}

/**
 * Измерить связь и пинг. Отказ самой проверки — не «нет связи»: прежний итог
 * остаётся. name — проверку попросил человек, об отказе надо сказать.
 */
export async function checkTunnelLink(id: string, name?: string): Promise<void> {
	const generation = tunnels.linkGeneration(id);
	try {
		const r = await api.checkConnectivity(id);
		tunnels.updateConnectivity(id, generation, r.connected, r.latency ?? null);
	} catch (e) {
		if (name) notifyFailure((reason) => m.tunnel_check_failed({ name, reason }), e);
	}
}

const SYSTEM_CHECK_OFF = 'systunnel_cc_disabled_';

/** Проверка связи системного туннеля выключена в этом браузере. */
export function systemCheckOff(id: string): boolean {
	return localStorage.getItem(SYSTEM_CHECK_OFF + id) === 'true';
}

export function setSystemCheckOff(id: string, off: boolean): void {
	localStorage.setItem(SYSTEM_CHECK_OFF + id, String(off));
}

/**
 * Добавить туннель и сразу включить. Не включился — туннель остаётся, причина
 * в уведомлении. Отказ импорта — уведомление и null.
 */
export async function importAndEnable(req: ImportConfRequest): Promise<AWGTunnel | null> {
	let tunnel;
	try {
		tunnel = await tunnels.importConfig(req);
	} catch (e) {
		notifyFailure((reason) => m.tunnel_import_failed({ reason }), e);
		return null;
	}
	tunnel.warnings?.forEach((w) => notifications.warning(w));
	const { id, name } = tunnel;
	try {
		await tunnels.start(id);
		notifications.success(m.tunnel_added_on({ name }), {
			duration: 10_000,
			action: { label: m.tunnel_added_turn_off(), onclick: () => void stopTunnel({ id, name }) },
		});
	} catch (e) {
		notifyFailure((reason) => m.tunnel_added_not_started({ name, reason }), e);
	}
	return tunnel;
}

/** Удалить туннель. На него ссылаются — вернуть, кто именно: показывает вызвавший. */
export async function removeTunnel({ id, name }: Named): Promise<'deleted' | 'failed' | TunnelReferencedError> {
	try {
		const r = await tunnels.remove(id);
		if (r.success && r.verified) notifications.success(m.tunnels_deleted_toast({ name }));
		else notifications.error(m.tunnels_delete_unverified({ name }));
		return 'deleted';
	} catch (e) {
		if (e instanceof Error && e.message === 'tunnel_referenced') {
			return (e as Error & { details: TunnelReferencedError }).details;
		}
		notifyFailure((reason) => m.tunnels_delete_failed({ name, reason }), e);
		return 'failed';
	}
}
