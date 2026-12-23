<script lang="ts">
	// Выход из панели — страница, а не вызов из меню: уход на неё видит `beforeNavigate` прежней.
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { LoadingSpinner } from '$lib/components/layout';
	import { auth } from '$lib/stores/auth';
	import { logoutRequest } from '$lib/stores/logoutRequest';

	onMount(async () => {
		if (logoutRequest.pending) await auth.logout();
		// `keepFocus`: форма входа уже на экране, курсор — в поле логина.
		void goto('/', { replaceState: true, keepFocus: true });
	});
</script>

<LoadingSpinner />
