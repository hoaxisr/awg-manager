<!-- Выход из панели — страница, а не вызов из меню: уход на неё видит `beforeNavigate` прежней. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { LoadingSpinner } from '$lib/components/layout';
	import { m } from '$lib/i18n';
	// Мимо `index`: тот тянет экран терминала.
	import { forgetSecrets } from '$lib/modules/terminal/prefs';
	import { coreAuth } from '$lib/stores/coreAuth';
	import { logoutIntent } from '$lib/stores/logoutIntent';
	import { notifyActionFailure } from '$lib/utils/failure';

	onMount(async () => {
		// Просьбу кладёт кнопка «Выйти»; при открытии адреса и по истории её нет, и выхода тоже.
		if (logoutIntent.asked) {
			logoutIntent.asked = false;
			// До ответа роутера: его может и не быть.
			forgetSecrets(sessionStorage);
			try {
				await coreAuth.logout();
			} catch (e) {
				notifyActionFailure(m.logout_failed(), e);
			}
		}
		// `keepFocus`: форма входа уже на экране, курсор — в первом пустом поле.
		void goto('/', { replaceState: true, keepFocus: true });
	});
</script>

<LoadingSpinner />
