<!-- Открытая страница компонента; адреса, которого у него нет, — «нет такой страницы». -->
<script lang="ts">
	import { PageProblem } from '$lib/components/layout';
	import { router } from './router.svelte';

	const Page = $derived(router.Page);
</script>

{#if Page}<Page />{:else}<PageProblem status={404} />{/if}
