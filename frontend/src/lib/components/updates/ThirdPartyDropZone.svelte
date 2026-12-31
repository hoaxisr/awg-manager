<!-- Область раздела сторонних компонентов с перетаскиванием архива .tar.zst. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { DropZone } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		label: string;
		enabled: boolean;
		maxLabel: string;
		ondropfile: (file: File) => void;
		element?: HTMLElement;
		children: Snippet;
	}

	let { label, enabled, maxLabel, ondropfile, element = $bindable(), children }: Props = $props();
</script>

<div class="third">
	<DropZone
		{label}
		{enabled}
		{ondropfile}
		guard
		title={m.components_third_drop_title()}
		hint={m.components_third_drop_hint({ max: maxLabel })}
		bind:element
	>
		{@render children()}
	</DropZone>
</div>

<style>
	/* Снизу вместе с отступом окна — как по бокам: футера у окна нет. */
	.third {
		margin-top: 32px;
		padding-bottom: 16px;
	}
</style>
