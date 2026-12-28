<!-- Подтверждение замены движка: что уйдёт, что останется и что будет с трафиком. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { ConfirmModal } from '$lib/components/ui';
	import { FIRC, type Swap } from './replace';

	interface Props {
		swap: Swap;
		title: (name: string) => string;
		/** Место есть только на один движок. */
		tight?: boolean;
		onconfirm: () => void;
		onclose: () => void;
	}

	let { swap, title, tight = false, onconfirm, onclose }: Props = $props();

	const old = $derived(title(swap.old));
	const points = $derived([
		m.components_swap_rules({ name: old }),
		m.components_swap_traffic(),
		...(swap.old === FIRC ? [m.components_swap_firc()] : []),
		...(tight ? [m.components_swap_tight({ name: old })] : []),
	]);
</script>

<ConfirmModal
	open
	title={m.components_swap_title()}
	message={m.components_swap_message({ old, next: title(swap.next) })}
	confirmLabel={m.components_swap_confirm()}
	onConfirm={onconfirm}
	onClose={onclose}
>
	<ul>
		{#each points as point (point)}<li>{point}</li>{/each}
	</ul>
</ConfirmModal>

<style>
	ul {
		display: grid;
		gap: 8px;
		margin: 12px 0 0;
		padding-left: 18px;
		list-style: disc;
		font-size: 14px;
		line-height: 1.4;
		overflow-wrap: anywhere;
	}
</style>
