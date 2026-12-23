<!-- «Следить за связью и менять узел самому»: переключатель и что при этом меняется. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Toggle } from '$lib/components/ui';
	import type { FreeVpnState } from './freeVpnState.svelte';
	import { targetKey } from './warpscoutUi';

	interface Props {
		st: FreeVpnState;
		checked: boolean;
		onchange: (v: boolean) => void;
		/** Туннель ProtonVPN: меняется сервер, а не узел WARP. */
		proton?: boolean;
		/** Туннель поверх другого: сервер сам переходит в режим нескольких профилей. */
		cascade?: boolean;
		/** targetKey туннеля, за которым будут следить, если он уже есть. */
		target?: string;
	}

	let { st, checked, onchange, proton = false, cascade = false, target = '' }: Props = $props();

	// В режиме одного профиля новый заменяет прежний: тот туннель останется без присмотра.
	const displaced = $derived(
		checked && !cascade && st.ws?.config.profileMode === 'single'
			? st.ws.config.profiles?.find((p) => p.enabled && targetKey(p.targetMode, p.targetId) !== target)
			: undefined,
	);
</script>

<div class="watch">
	<Toggle {checked} size="sm" spinner="none" label={m.freevpn_watch_label()} {onchange} />
	<p class="kv-muted">{proton ? m.freevpn_watch_hint_proton() : m.freevpn_watch_hint()}</p>
	{#if displaced}
		<p class="field-callout-warn">{m.freevpn_watch_displaced({ name: displaced.name })}</p>
	{/if}
</div>

<style>
	.watch {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
	p {
		margin: 0;
	}
</style>
