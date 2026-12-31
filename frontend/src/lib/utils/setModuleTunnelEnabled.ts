// Переключатель туннеля компонента — список и «Обзор»; ждёт перечитывания, как `setTunnelEnabled`.
import { setModuleTunnelEnabled, type ModuleTunnel } from '$lib/api/moduleTunnels';
import { moduleTunnels } from '$lib/stores/moduleTunnels';
import { notifyToggleFailure } from './failure';

export async function toggleModuleTunnel(t: ModuleTunnel): Promise<void> {
	const on = !t.enabled;
	try {
		await setModuleTunnelEnabled(t.id, on);
		await moduleTunnels.refetch();
	} catch (e) {
		notifyToggleFailure(t.name, on, e);
	}
}
