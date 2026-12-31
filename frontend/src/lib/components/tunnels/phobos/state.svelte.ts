// Состояние компонента — одно на панель. Читается, только пока на него смотрят: без туннелей PhobosWG
// на странице запроса к компоненту нет.
import { fromStore } from 'svelte/store';
import { onStream } from '$lib/api/events';
import type { Tunnel } from '$lib/api/tunnels';
import { PHOBOS_DOWNLOAD, PHOBOS_STATE } from '$lib/modules/phobos/resources';
import { modules } from '$lib/stores/modules';
import { createPollingStore } from '$lib/stores/polling';
import { registerStore } from '$lib/stores/storeRegistry';
import { getState, isPhobos, MODULE, type Progress, type State } from './api';
import { trouble, type Trouble } from './texts';

export const phobosState = createPollingStore<State>(getState, { staleTime: 0 });
registerStore(PHOBOS_STATE, phobosState);

/** Ход загрузки идёт потоком: перечитывать ради него состояние незачем. Возвращает отписку. */
export const watchDownload = (): (() => void) =>
	onStream(PHOBOS_DOWNLOAD, (p) =>
		phobosState.patch((s) => ({ ...s, engine: { ...s.engine, state: 'downloading', progress: p as Progress } })),
	);

/** `unknown` — список компонентов ещё не пришёл; `down` — установлен, но не работает. */
export type Component = 'unknown' | 'absent' | 'starting' | 'down' | 'running';

/** Подписка — на время чтения `current`. */
export function phobosComponent() {
	const rows = fromStore(modules);
	return {
		get current(): Component {
			const list = rows.current.data;
			if (!list) return 'unknown';
			const state = list.find((r) => r.name === MODULE)?.state;
			if (!state) return 'absent';
			return state === 'running' || state === 'starting' ? state : 'down';
		},
	};
}

/** Почему туннель списка не работает, хотя ядро пишет «Подключается»; `null` — говорить нечего. */
export function phobosTroubles(): (t: Tunnel) => Trouble | null {
	const component = phobosComponent();
	const state = fromStore(phobosState);
	return (t) => {
		if (!isPhobos(t) || !t.enabled) return null;
		const now = component.current;
		if (now !== 'running') return now === 'absent' || now === 'down' ? trouble('component') : null;
		const row = state.current.data?.tunnels.find((r) => r.id === t.id);
		return row ? trouble(row.state) : null;
	};
}
