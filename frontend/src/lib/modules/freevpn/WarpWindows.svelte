<!-- Окна раздела WARP: настройки поиска и окна подключения. -->
<script lang="ts">
	import { locale } from '$lib/i18n';
	import AccountImport from './AccountImport.svelte';
	import { notifyFailed } from './controls.svelte';
	import LicenseEditor from './LicenseEditor.svelte';
	import MaskingEditor from './MaskingEditor.svelte';
	import MaskingSearch from './MaskingSearch.svelte';
	import ReleaseModal from './ReleaseModal.svelte';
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

{#key windows.current}
	{#if name === 'server' && row}
		<ServerPicker {st} {row} onclose={windows.close} />
	{:else if name === 'masking' && row && st.data}
		<MaskingEditor {st} tunnelId={row.id} onsearch={() => windows.show('maskingSearch', row.id)} onclose={windows.close} />
	{:else if name === 'maskingSearch' && row}
		<MaskingSearch {st} tunnelId={row.id} onclose={windows.close} />
	{:else if name === 'license' && (row || !windows.current?.id)}
		<!-- Без подключения — ключ основного аккаунта. -->
		<LicenseEditor {st} tunnelId={row?.ownAccount ? row.id : undefined} onclose={windows.close} />
	{:else if name === 'release' && row}
		<ReleaseModal {st} {row} onclose={windows.close} />
	{:else if name === 'import'}
		<AccountImport {st} onclose={windows.close} />
	{/if}
{/key}
