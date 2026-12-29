<!-- Показ скачанного стороннего архива и его подтверждение или отмена. -->
<script lang="ts">
	import type { CatalogView, ModuleRow, Pending } from '$lib/api/coreModules';
	import { locale, m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import EngineSwapConfirm from './EngineSwapConfirm.svelte';
	import { engineText, pendingSwap, type Swap } from './replace';
	import ThirdPartyDetails from './ThirdPartyDetails.svelte';

	interface Props {
		pending: Pending;
		list: ModuleRow[];
		catalog: CatalogView;
		title: (name: string) => string;
		busy: boolean;
		operating: boolean;
		onconfirm: (pending: Pending, swap: Swap | null) => void;
		oncancel: () => void;
	}

	let { pending, list, catalog, title, busy, operating, onconfirm, oncancel }: Props = $props();

	const swap = $derived(pendingSwap(pending, list, catalog));
	/** Замена, о которой спрашивают. */
	let asking = $state.raw<Swap | null>(null);
	const engine = $derived(engineText(pending, list, catalog, locale.current));
	const names = (all: string[]) => all.map(title).join(', ');

	function accept(choice: Swap | null): void {
		asking = null;
		onconfirm(pending, choice);
	}
</script>

<ThirdPartyDetails {pending} {title} {engine} />
{#if pending.same}
	<p class="note">{m.components_third_same()}</p>
{:else}
	{#if pending.missing.length}
		<p class="field-callout-warn">{m.components_third_missing({ names: names(pending.missing) })}</p>
	{/if}
	<p class="field-callout-warn">{m.components_third_warning()}</p>
{/if}
<div class="kv-actions">
	{#if !pending.same}
		<Button
			variant="primary"
			size="md"
			loading={busy}
			disabled={operating}
			onclick={() => (swap ? (asking = swap) : accept(null))}>{m.components_third_install()}</Button
		>
	{/if}
	<Button variant="secondary" size="md" disabled={busy} onclick={oncancel}>
		{m.components_third_cancel()}
	</Button>
</div>

{#if asking}
	<EngineSwapConfirm
		swap={asking}
		title={(name) => (name === pending.name ? pending.title[locale.current] : title(name))}
		onconfirm={() => accept(asking)}
		onclose={() => (asking = null)}
	/>
{/if}

<style>
	.note {
		margin: 12px 0 0;
		font-size: 14px;
	}

	.field-callout-warn {
		margin-top: 12px;
		font-size: 13px;
	}

	.kv-actions {
		margin-top: 16px;
	}

	@media (max-width: 640px) {
		.kv-actions > :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
