<script lang="ts">
	import type { Snippet } from 'svelte';
	import CoreLogin from '$lib/components/CoreLogin.svelte';

	let { children }: { children: Snippet } = $props();
</script>

<!-- Обёртка здесь, а не в странице: загрузка страницы начинается после входа. -->
<CoreLogin>{@render children()}</CoreLogin>
