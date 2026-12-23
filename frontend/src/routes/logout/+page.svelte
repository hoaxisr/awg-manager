<script lang="ts">
	// Выход из панели — страница, а не вызов из меню: уход на неё видит `beforeNavigate` прежней.
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { LoadingSpinner } from '$lib/components/layout';
	// Мимо `index`: тот тянет экран терминала.
	import { forgetSecrets } from '$lib/modules/terminal/prefs';
	import { auth } from '$lib/stores/auth';
	import { logoutRequest } from '$lib/stores/logoutRequest';

	onMount(async () => {
		if (logoutRequest.pending) {
			// До ответа роутера: его может и не быть.
			forgetSecrets(sessionStorage);
			await auth.logout();
		}
		// `keepFocus`: форма входа уже на экране, курсор — в поле логина.
		void goto('/', { replaceState: true, keepFocus: true });
	});
</script>

<LoadingSpinner />
