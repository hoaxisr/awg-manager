<!-- Окна раздела WARP: настройки поиска и окна подключения. -->
<script lang="ts">
	import { locale } from '$lib/i18n';
	import { notifyFailed } from './controls.svelte';
	import type { WarpRow } from './rows';
	import SearchSettings from './SearchSettings.svelte';
	import ServerPicker from './ServerPicker.svelte';
	import type { FreeVpnState } from './state.svelte';
	import type { WarpWindows } from './warpWindows.svelte';

	interface Props {
		st: FreeVpnState;
		windows: WarpWindows;
		rows: WarpRow[];
	}

	let { st, windows, rows }: Props = $props();

	const name = $derived(windows.current?.name);
	// Подключения уже нет — окно пропадает вместе с ним.
	const row = $derived(rows.find((r) => r.id === windows.current?.id));
</script>

{#if st.data}
	<SearchSettings
		bind:open={() => (name === 'skip' || name === 'via' ? name : null), (next) => next ?? windows.close()}
		config={st.data.config}
		routes={st.routes}
		locale={locale.current}
		onsaved={(config) => void st.apply({ config })}
		onerror={notifyFailed}
	/>
{/if}

{#if name === 'server' && row}
	{#key row.id}
		<ServerPicker {st} {row} onclose={windows.close} />
	{/key}
{/if}
