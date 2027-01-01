<!-- Режим политики доступа: устройства политики идут через Shoes целиком. Разрешают его в самой политике, на странице роутера. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Card, Checkbox } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		enabled: boolean;
		/** Включено в сохранённой модели. */
		saved: boolean;
		onchange: (enabled: boolean) => void;
	}

	let { enabled, saved, onchange }: Props = $props();
</script>

<Card>
	<h2 class="kv-title">{m.m_shoes_policy_title()}</h2>
	<p class="kv-desc">{m.m_shoes_policy_desc()}</p>
	<div class="use">
		<Checkbox label={m.m_shoes_policy_use()} checked={enabled} {onchange} />
	</div>
	{#if enabled}
		<p class="kv-desc">{m.m_shoes_policy_next()} <a href="/policies">{m.m_shoes_policy_open()}</a></p>
		<Notice tone="warn">{m.m_shoes_policy_slow()}</Notice>
	{:else if saved}
		<Notice tone="warn">{m.m_shoes_policy_removing()}</Notice>
	{/if}
</Card>

<style>
	.use {
		margin: 16px 0 8px;
	}
</style>
