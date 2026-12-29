<!-- «Для кого» на странице группы: коротко и по именам. -->
<script lang="ts">
	import { Pencil } from 'lucide-svelte';
	import { IconButton } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { entryName, summary } from '$lib/utils/audience';
	import { audienceOf, devicesOf, policiesOf } from './audienceData';
	import type { Group, Hosts, Policy } from './groupTypes';
	import PageCard from '$lib/components/routing/PageCard.svelte';

	interface Props {
		group: Group;
		/** `null` — не прочитаны: вместо имён будут адреса. */
		hosts: Hosts | null;
		policies: Policy[] | null;
		readonly: boolean;
		problem?: string;
		/** Без него карандаша нет. */
		onchange?: () => void;
	}

	let { group, hosts, policies, readonly, problem, onchange }: Props = $props();

	const devices = $derived(hosts ? devicesOf(hosts) : []);
	const known = $derived(policiesOf(policies ?? []));
	const audience = $derived(audienceOf(group.devices));
	const text = $derived(summary(audience.value, devices, known));
	const except = $derived(audience.except.map((e) => entryName(e, devices, known)).join(', '));
</script>

<PageCard id="devices" title={m.audience_title()} {problem}>
	{#snippet actions()}
		{#if onchange && !readonly}
			<IconButton size="md" ariaLabel={m.common_edit()} onclick={onchange}><Pencil aria-hidden="true" /></IconButton>
		{/if}
	{/snippet}
	{text.title}
	{#if text.names.length}<small>{text.names.join(', ')}</small>{/if}
	{#if except}<small>{m.m_firc_except_too({ names: except })}</small>{/if}
</PageCard>

<style>
	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
		overflow-wrap: anywhere;
	}
</style>
