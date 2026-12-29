// Действия над туннелем ядра — общие у карточки и меню строки. Итог и отказ — уведомлением.
import * as api from '$lib/api/tunnels';
import type { Tunnel } from '$lib/api/tunnels';
import { notifications } from '$lib/stores/notifications';
import { m } from '$lib/i18n';
import { downloadText } from './download';
import { notifyDeleteFailure, notifyFailure } from './failure';

export async function checkLink({ id, name }: Pick<Tunnel, 'id' | 'name'>, owner?: api.TunnelOwner): Promise<void> {
	const failed = (reason: string) => m.tunnel_check_failed({ name, reason });
	try {
		const r = await api.testConnectivity(id, owner);
		if (r.ok) notifications.success(m.tunnels_check_ok({ name, ms: r.latencyMs ?? 0 }));
		else notifications.error(failed(r.reason ?? m.tunnel_state_no_link()));
	} catch (e) {
		notifyFailure(failed, e);
	}
}

/** Ход перезапуска видно по состоянию туннеля. */
export async function restartTunnel({ id, name }: Tunnel): Promise<void> {
	try {
		await api.restart(id);
	} catch (e) {
		notifyFailure((reason) => m.tunnels_restart_failed({ name, reason }), e);
	}
}

export async function downloadConf({ id, name }: Tunnel): Promise<void> {
	try {
		const { conf } = await api.exportConf(id);
		// Косая черта и прочее, чего не бывает в имени файла.
		downloadText(`${name.replace(/[\\/:*?"<>|]/g, '_')}.conf`, conf);
	} catch (e) {
		notifyFailure((reason) => m.tunnels_conf_failed({ name, reason }), e);
	}
}

/** `true` — удалён. */
export async function removeTunnel({ id, name }: Tunnel): Promise<boolean> {
	try {
		await api.remove(id);
		notifications.success(m.tunnels_deleted_toast({ name }));
		return true;
	} catch (e) {
		notifyDeleteFailure(name, e);
		return false;
	}
}
