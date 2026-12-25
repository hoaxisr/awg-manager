<script lang="ts">
	import type { Snippet } from 'svelte';
	import CoreLogin from '$lib/components/CoreLogin.svelte';

	let { children }: { children: Snippet } = $props();
</script>

<CoreLogin>{@render children()}</CoreLogin>
