<script lang="ts">
	import { page } from '$app/stores';
	import ModuleTunnelCard from '$lib/components/tunnels/module/ModuleTunnelCard.svelte';

	const id = $derived($page.params.id ?? '');
</script>

{#key id}
	<ModuleTunnelCard {id} />
{/key}
