// Включить или выключить туннель ядра — «Обзор» и список. Отказ — уведомление с причиной ядра;
// новое состояние придёт по подсказке `tunnels`.
import { start, stop, type Tunnel } from '$lib/api/tunnels';
import { notifyToggleFailure } from './failure';

export async function setTunnelEnabled(t: Tunnel, on: boolean): Promise<void> {
	try {
		await (on ? start : stop)(t.id);
	} catch (e) {
		notifyToggleFailure(t.name, on, e);
	}
}
