<!-- «Как идти к серверам» у обоих движков: через что выходить; своё движка — под списком. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import PageCard from '../PageCard.svelte';

	interface Props {
		title: string;
		help?: string;
		value: string;
		options: DropdownOption[];
		readonly?: boolean;
		problem?: string;
		onchange: (value: string) => void;
		children?: Snippet;
	}

	let { title, help, value, options, readonly = false, problem, onchange, children }: Props = $props();

	/** Выбранный, которого уже нет, из списка не пропадает. */
	const shown = $derived(
		value && !options.some((o) => o.value === value) ? [...options, { value, label: value, description: m.m_proxy_uplink_gone() }] : options,
	);
</script>

<PageCard id="uplink" {title} {help} {problem}>
	<div class="fields">
		<Dropdown ariaLabel={title} {value} options={shown} disabled={readonly} fullWidth {onchange} />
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
