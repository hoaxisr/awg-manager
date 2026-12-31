<!-- Окна подключения: «Если связь пропала» и «Смены сервера». -->
<script lang="ts">
	import AutoswapEditor from './AutoswapEditor.svelte';
	import type { TunnelControls } from './controls.svelte';
	import { unchecked, type VpnRow } from './rows';
	import SwapHistory from './SwapHistory.svelte';

	interface Props {
		controls: TunnelControls;
		/** Подключения всех VPN страницы. */
		rows: VpnRow[];
		locale: string;
	}

	let { controls, rows, locale }: Props = $props();

	const tuned = $derived(rows.find((r) => r.id === controls.tuning));
	const recalled = $derived(rows.find((r) => r.id === controls.history));
</script>

{#if tuned?.auto && tuned.check}
	<AutoswapEditor
		vpn={tuned.vpn}
		auto={tuned.auto}
		check={tuned.check}
		{locale}
		saving={controls.saving}
		onsave={(change) => controls.saveTuning(change)}
		onclose={() => (controls.tuning = '')}
	/>
{/if}

{#if recalled?.auto}
	<SwapHistory
		auto={recalled.auto}
		colo={recalled.colo}
		endpoint={recalled.endpoint}
		unchecked={unchecked(recalled)}
		{locale}
		onclose={() => (controls.history = '')}
	/>
{/if}
