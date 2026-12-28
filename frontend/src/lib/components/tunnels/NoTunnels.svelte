<!-- Туннелей ещё нет: фраза и кнопка добавления. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { EmptyState } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
</script>

<EmptyState title={m.tunnels_awg_empty()}>
	{#snippet action()}
		<Button variant="primary" size="md" onclick={() => goto('/tunnels/new')}>{m.tunnels_add_tunnel()}</Button>
	{/snippet}
</EmptyState>
