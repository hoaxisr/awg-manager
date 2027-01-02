<!-- MTU туннеля изменили в веб-интерфейсе роутера: взять его значение или вернуть сохранённое. -->
<script lang="ts">
	import { edit, restoreMtu, type Tunnel } from '$lib/api/tunnels';
	import RouterChange from '$lib/components/ui/RouterChange.svelte';
	import { m } from '$lib/i18n';
	import { mtuField } from '$lib/schemas/tunnel';
	import { tunnels } from '$lib/stores/tunnels';
	import { failureText } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';

	let { tunnel: t, mtu }: { tunnel: Tunnel; mtu: number } = $props();

	const request = new Request();

	/** Роутеру можно задать и такой MTU, какого запись не примет: сказать словами, не посылая. */
	async function take(): Promise<void> {
		if (!mtuField().safeParse(mtu).success) throw new Error(m.tunnel_mtu_range());
		await edit(t.id, { interface: { ...t.interface, mtu } });
	}

	const act = (send: () => Promise<void>) => () =>
		request.run(async () => {
			await send();
			await tunnels.refetch();
		});
</script>

<div class="change">
	<RouterChange
		text={m.tunnel_mtu_changed({ router: mtu, saved: t.interface.mtu })}
		failed={request.error ? failureText(m.tunnel_mtu_failed(), request.error) : undefined}
		busy={request.busy}
		take={{ label: m.tunnel_mtu_take({ mtu }), run: act(take) }}
		restore={{ label: m.tunnel_mtu_restore({ mtu: t.interface.mtu }), run: act(() => restoreMtu(t.id)) }}
	/>
</div>

<style>
	/* Ниже — «Трафик», своего отступа сверху у него нет. */
	.change {
		margin-bottom: 16px;
	}
</style>
