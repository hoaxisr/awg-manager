// Черновик прокси поверх прочитанного у `fircd`: записывается весь набор, собранный из свежего чтения.
import { Draft } from './draft.svelte';
import { same } from './tunnelSame';
import type { TunnelConfig } from './tunnelTypes';
import type { TunnelsStore } from './tunnels.svelte';

export class TunnelDraft extends Draft<TunnelConfig> {
	constructor(
		private readonly store: TunnelsStore,
		private readonly id: string,
	) {
		super();
	}

	base = $derived.by(() => this.store.tunnels?.find((t) => t.id === this.id) ?? null);

	protected busy = () => this.store.saving;
	protected same = (_: keyof TunnelConfig, a: unknown, b: unknown) => same(a, b);

	protected async reread() {
		await this.store.loadTunnels();
		if (this.store.error) throw this.store.error;
	}

	protected async write(_: TunnelConfig, patch: Partial<TunnelConfig>) {
		// Удалённого туннеля в свежем наборе нет — правка его не вернёт.
		await this.store.writeOne(this.id, () => patch);
	}

	protected reload = () => this.store.load();
}
