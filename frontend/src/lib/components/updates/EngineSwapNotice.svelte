<!-- После замены FIRC: компонента уже нет, а сам FIRC остался на роутере выключенным. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import type { ComponentsState } from './componentsState.svelte';
	import { FIRC } from './replace';

	let { state: components }: { state: ComponentsState } = $props();

	const has = (name: string) => components.list?.some((r) => r.name === name);
	/** Замена дошла до конца: новый встаёт, только когда прежнего уже нет. */
	const done = $derived(components.swap?.old === FIRC && !components.catalog?.operation && has(components.swap.next));
</script>

{#if done}
	<Plate>
		<b>{m.components_firc_off_title()}</b>
		<p>{m.components_firc_off_text()}</p>
		<p>{m.components_firc_off_alone()}</p>
		<code>rm /opt/etc/firc/disabled && /opt/etc/init.d/S99firc start</code>
		<div class="kv-links"><Button variant="link" onclick={() => (components.swap = null)}>{m.common_hide()}</Button></div>
	</Plate>
{/if}

<style>
	p {
		margin: 6px 0 0;
	}

	code {
		display: block;
		margin-top: 6px;
		font-size: 13px;
		overflow-wrap: anywhere;
		user-select: all;
	}
</style>
