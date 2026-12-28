<script lang="ts">
	// Прокси FIRC: карточки — задачи 11–13 плана.
	import Notice from '$lib/components/routing/Notice.svelte';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
</script>

<FircFrame description={m.m_firc_proxy_desc()}>
	{#snippet children(view)}
		{#if !view.on && !view.locked}
			<Notice>
				{m.m_firc_proxy_off()}
				{#snippet actions()}
					<a class="kv-link" href="/engine/firc">{m.m_firc_to_routing()}</a>
				{/snippet}
			</Notice>
		{/if}
		<p class="kv-muted">{m.m_firc_later()}</p>
	{/snippet}
</FircFrame>
