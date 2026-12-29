<script lang="ts">
	import { page } from '$app/stores';
	import RouterCard from '$lib/components/tunnels/router/RouterCard.svelte';

	const id = $derived($page.params.id ?? '');
</script>

{#key id}
	<RouterCard {id} />
{/key}
