// Включить или выключить туннель ядра — «Обзор» и список. Отказ — уведомление с причиной ядра.
// Ждёт перечитывания списка: иначе переключатель на миг вернулся бы в прежнее положение.
import { start, stop, type Tunnel } from '$lib/api/tunnels';
import { tunnels } from '$lib/stores/tunnels';
import { notifyToggleFailure } from './failure';

export async function setTunnelEnabled(t: Tunnel, on: boolean): Promise<void> {
	try {
		await (on ? start : stop)(t.id);
		// Отказ перечитывания сюда не доходит: стор держит его у себя.
		await tunnels.refetch();
	} catch (e) {
		notifyToggleFailure(t.name, on, e);
	}
}
