<!-- «Как выбирать узел» у обоих движков: переключатель способа; своё движка — под ним. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { SegmentedControl } from '$lib/components/ui';
	import PageCard from '../PageCard.svelte';

	interface Props {
		title: string;
		value: string;
		options: { value: string; label: string }[];
		readonly?: boolean;
		problem?: string;
		onchange: (value: string) => void;
		children?: Snippet;
	}

	let { title, value, options, readonly = false, problem, onchange, children }: Props = $props();
</script>

<PageCard id="select" {title} {problem}>
	<div class="fields">
		<SegmentedControl {value} {options} ariaLabel={title} disabled={readonly} fullWidth {onchange} />
		{@render children?.()}
	</div>
</PageCard>

<style>
	.fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}
</style>
