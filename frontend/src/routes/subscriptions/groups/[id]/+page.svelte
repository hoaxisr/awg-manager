<script lang="ts">
	import { page } from '$app/stores';
	import { api } from '$lib/api/client';
	import { PageContainer } from '$lib/components/layout';
	import SubscriptionGroupMembers from '$lib/components/subscriptions/SubscriptionGroupMembers.svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import type { SubscriptionGroup, SubscriptionMember } from '$lib/types';

	let group = $state<SubscriptionGroup | null>(null);
	let details = $state.raw(new Map<string, SubscriptionMember>());
	let error = $state<UiText>('');
	$effect(() => {
		const id = $page.params.id;
		let current = true;
		group = null;
		error = '';
		details = new Map();
		async function load() {
			try {
				const groups = await api.listSubscriptionGroups();
				if (!current) return;
				const match = groups.find(g => g.id === id);
				if (!match) {
					error = () => m.subscriptions_group_missing();
					return;
				}
				group = match;
				const sources = await Promise.allSettled(match.useSubscriptionIds.map(id => api.getSubscription(id)));
				if (!current) return;
				const members = new Map<string, SubscriptionMember>();
				for (const source of sources) {
					if (source.status !== 'fulfilled') continue;
					for (const member of source.value.members ?? []) members.set(member.tag, member);
				}
				details = members;
			} catch (e) {
				if (current) error = failureText(m.failure_not_loaded(), e);
			}
		}
		void load();
		return () => { current = false; };
	});
</script>

<svelte:head>
	<title>{group?.label ?? m.nav_item_subscriptions()} - AWG Manager</title>
</svelte:head>

<PageContainer width="wide">
	{#if error}
		<p role="alert">{uiText(error)}</p>
	{:else if group}
		{#key group.id}<SubscriptionGroupMembers {group} {details} />{/key}
	{:else}
		<p>{m.common_loading()}</p>
	{/if}
</PageContainer>
