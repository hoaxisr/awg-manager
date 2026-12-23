<script lang="ts">
	// Выход из панели — страница, а не вызов из меню: уход на неё видит `beforeNavigate` прежней.
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { LoadingSpinner } from '$lib/components/layout';
	import { auth } from '$lib/stores/auth';

	onMount(async () => {
		await auth.logout();
		// Адрес `/logout` не остаётся: после нового входа он вывел бы снова.
		void goto('/', { replaceState: true });
	});
</script>

<LoadingSpinner />
