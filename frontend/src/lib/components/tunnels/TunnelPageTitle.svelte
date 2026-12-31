<!-- Заголовок вкладки браузера у карточек туннелей. -->
<script lang="ts">
	import { m } from '$lib/i18n';

	let { name }: { name: string | undefined } = $props();
</script>

<svelte:head>
	<title>{name || m.tunnel_detail_title_fallback()} - AWG Manager</title>
</svelte:head>
