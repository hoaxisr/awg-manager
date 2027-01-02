// Какое окно раздела WARP открыто и у какого подключения. Новое окно — имя здесь и ветка в `WarpWindows`.
import type { FreeVpnState } from './state.svelte';

/** `skip` и `via` — настройки поиска, общие для всех подключений. */
export type WarpWindow = 'skip' | 'via' | 'server' | 'masking' | 'maskingSearch' | 'license' | 'import' | 'release';

export class WarpWindows {
	current = $state.raw<{ name: WarpWindow; id: string } | null>(null);

	#st: FreeVpnState;
	constructor(st: FreeVpnState) {
		this.#st = st;
	}

	show = (name: WarpWindow, id = ''): void => {
		this.current = { name, id };
		// Подключение могло появиться или упасть без события для этой страницы.
		if (name === 'via') void this.#st.reloadTunnels();
	};

	close = (): void => void (this.current = null);
}
