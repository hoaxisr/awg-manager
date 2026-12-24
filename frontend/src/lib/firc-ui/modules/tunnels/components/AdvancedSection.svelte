<script lang="ts">
  import Select from "../../../components/ui/Select.svelte";
  import Switch from "../../../components/ui/Switch.svelte";
  import { interfaces } from "../../../data/interfaces.svelte";
  import { t } from "../../../data/locale.svelte";
  import type { TunnelsStore } from "../tunnels.svelte";

  import { skippedLabels } from "../tunnel-editor";
  import type { ClientTunnel } from "../tunnels-data";

  let { store, tunnel = $bindable() }: { store: TunnelsStore; tunnel: ClientTunnel } = $props();

  const isLatency = $derived(tunnel.select === "latency");
  const timeoutMax = $derived(isLatency ? 60 : 600);
  const timeoutBad = $derived(
    !Number.isInteger(tunnel.advanced.timeout) ||
      tunnel.advanced.timeout < 1 ||
      tunnel.advanced.timeout > timeoutMax,
  );
  const refusal = $derived(store.refusalFor(tunnel.id));
  const parseUrls = (val: string) =>
    val
      .split("\n")
      .map((s) => s.trim())
      .filter(Boolean);
  let urlsDraft = $state("");
  $effect(() => {
    const joined = (tunnel.checkUrls ?? []).join("\n");
    if (parseUrls(urlsDraft).join("\n") !== joined) {
      urlsDraft = joined;
    }
  });
  const hasCheckUrls = $derived((tunnel.checkUrls?.length ?? 0) > 0);
  const selIv = $derived(
    tunnel.selectedCheckInterval === undefined ? 0 : tunnel.selectedCheckInterval,
  );
  const selIvBad = $derived(!Number.isInteger(selIv) || selIv < 0 || selIv >= tunnel.interval);
  const tol = $derived(tunnel.tolerance === undefined ? 50 : tunnel.tolerance);
  const tolBad = $derived(!Number.isInteger(tol) || tol < 0 || tol > 10000);
  let idleEl: HTMLInputElement | undefined = $state();
  let idleBadInput = $state(false);
  let lastIdleWant = "";
  const idleBad = $derived(
    idleBadInput ||
      (tunnel.idleTimeout != null &&
        (!Number.isInteger(tunnel.idleTimeout) ||
          tunnel.idleTimeout < 0 ||
          tunnel.idleTimeout > 86400 ||
          (tunnel.idleTimeout > 0 && tunnel.idleTimeout < tunnel.interval))),
  );
  $effect(() => {
    const want = tunnel.idleTimeout == null ? "" : String(tunnel.idleTimeout);
    const changed = want !== lastIdleWant;
    lastIdleWant = want;
    if (changed) idleBadInput = false;
    if (idleEl && !idleBadInput && idleEl.value !== want) {
      idleEl.value = want;
    }
  });
  function onCheckUrls(e: Event) {
    urlsDraft = (e.currentTarget as HTMLTextAreaElement).value;
    tunnel.checkUrls = parseUrls(urlsDraft);
    if (tunnel.checkUrls.length === 0) tunnel.checkStatus = "";
  }
  function onCheckUrlsBlur() {
    urlsDraft = (tunnel.checkUrls ?? []).join("\n");
  }
  function onIdleInput(e: Event) {
    const el = e.currentTarget as HTMLInputElement;
    if (el.validity?.badInput) {
      idleBadInput = true;
      return;
    }
    idleBadInput = false;
    const raw = el.value.trim();
    tunnel.idleTimeout = raw === "" ? undefined : Number(raw);
  }
  function onIdleBlur() {
    if (!idleEl || !idleBadInput) return;
    idleBadInput = false;
    idleEl.value = tunnel.idleTimeout == null ? "" : String(tunnel.idleTimeout);
  }
  const tcpPort = $derived(store.stateOf(tunnel.id)?.tcpPort ?? 0);
  const tcpSkipped = $derived(
    skippedLabels(store.stateOf(tunnel.id)?.tcpSkipped ?? [], interfaces.list),
  );
  const fingerprintOptions = $derived([
    { value: "", label: t("From the link") },
    { value: "chrome", label: "Chrome" },
    { value: "firefox", label: "Firefox" },
  ]);
  const notes = $derived(tunnel.advanced.kernelTcp || tunnel.desync);
  const tcpOff = $derived(store.stateOf(tunnel.id)?.tcpOff ?? "");
  const offText = $derived(
    tcpOff === "acl"
      ? t(
          "Not working now: an access list cannot be read or judged, TCP goes through the TUN. Details in the journal",
        )
      : tcpOff === "kernel"
        ? t("Not working now: the kernel lacks REDIRECT or addrtype, TCP goes through the TUN")
        : tcpOff === "refused"
          ? t(
              "Not working now: the kernel refused the redirect rule, TCP goes through the TUN. Details in the journal",
            )
          : t("Not working now: TCP goes through the TUN. Details in the journal"),
  );
</script>

{#if !tunnel.desync}
  <div class="row">
    <div class="label">
      <div class="name">{t("Connect timeout")}</div>
      <div class="hint">
        {isLatency
          ? t("How long to wait for a node check, 1 to 60 s")
          : t("How long to wait for a node to answer a new connection")}
      </div>
      {#if refusal?.field === "advanced.timeout"}
        <div class="hint bad">{refusal.error}</div>
      {/if}
    </div>
    <div class="controls">
      <input
        type="number"
        min="1"
        max={timeoutMax}
        aria-label={t("Connect timeout")}
        class:invalid={timeoutBad}
        aria-invalid={timeoutBad}
        bind:value={tunnel.advanced.timeout}
      />
      <span class="unit">{t("s")}</span>
    </div>
  </div>
  {#if isLatency}
    <div class="row">
      <div class="label">
        <div class="name">{t("Active node check")}</div>
        <div class="hint">
          {t("How often to check active nodes; 0 uses the main interval")}
        </div>
        {#if refusal?.field === "selectedCheckInterval"}
          <div class="hint bad">{refusal.error}</div>
        {/if}
      </div>
      <div class="controls">
        <input
          type="number"
          min="0"
          max="86400"
          aria-label={t("Active node check")}
          class:invalid={selIvBad}
          aria-invalid={selIvBad}
          bind:value={tunnel.selectedCheckInterval}
        />
        <span class="unit">{t("s")}</span>
      </div>
    </div>
    <div class="row">
      <div class="label">
        <div class="name">{t("Latency margin")}</div>
        <div class="hint">{t("Switch only when a reserve is faster by more than this")}</div>
        {#if refusal?.field === "tolerance"}
          <div class="hint bad">{refusal.error}</div>
        {/if}
      </div>
      <div class="controls">
        <input
          type="number"
          min="0"
          max="10000"
          aria-label={t("Latency margin")}
          class:invalid={tolBad}
          aria-invalid={tolBad}
          bind:value={tunnel.tolerance}
        />
        <span class="unit">{t("ms")}</span>
      </div>
    </div>
  {/if}
  <div class="row">
    <div class="label">
      <div class="name">{t("Idle pause")}</div>
      <div class="hint">
        {t("Pause background checks when there is no traffic; empty uses the default")}
      </div>
      {#if refusal?.field === "idleTimeout"}
        <div class="hint bad">{refusal.error}</div>
      {/if}
    </div>
    <div class="controls">
      <input
        type="number"
        min="0"
        max="86400"
        aria-label={t("Idle pause")}
        placeholder={isLatency ? String(Math.max(1800, tunnel.interval)) : "0"}
        class:invalid={idleBad}
        aria-invalid={idleBad}
        bind:this={idleEl}
        oninput={onIdleInput}
        onblur={onIdleBlur}
      />
      <span class="unit">{t("s")}</span>
    </div>
  </div>
  <div class="row">
    <div class="label">
      <div class="name">{t("Custom check URLs")}</div>
      <div class="hint">{t("One URL per line, up to 8; empty uses the global check address")}</div>
      {#if refusal?.field.startsWith("checkUrls")}
        <div class="hint bad">{refusal.error}</div>
      {/if}
    </div>
    <div class="controls">
      <textarea
        rows="3"
        class="wide"
        aria-label={t("Custom check URLs")}
        placeholder="https://example.com/"
        value={urlsDraft}
        oninput={onCheckUrls}
        onblur={onCheckUrlsBlur}
      ></textarea>
    </div>
  </div>
  {#if hasCheckUrls}
    <div class="row">
      <div class="label">
        <div class="name">{t("Accepted HTTP codes")}</div>
        <div class="hint">{t("Examples: *, 204, 200-299")}</div>
        {#if refusal?.field === "checkStatus"}
          <div class="hint bad">{refusal.error}</div>
        {/if}
      </div>
      <div class="controls">
        <input
          type="text"
          class="wide"
          aria-label={t("Accepted HTTP codes")}
          placeholder={(tunnel.checkUrls?.length ?? 0) > 1 ? "200-299" : ""}
          bind:value={tunnel.checkStatus}
        />
      </div>
    </div>
  {/if}
  <div class="row">
    <div class="label">
      <div class="name">{t("Certificate check")}</div>
      <div class="hint">{t("Off only for a server with a self-signed certificate you trust")}</div>
    </div>
    <div class="controls">
      <Switch
        aria-label={t("Certificate check")}
        checked={!tunnel.advanced.insecure}
        onCheckedChange={(v: boolean) => (tunnel.advanced.insecure = !v)}
      />
    </div>
  </div>
{/if}
<div class="row">
  <div class="label">
    <div class="name">{t("TCP through the kernel")}</div>
    <div class="hint">
      {tunnel.desync
        ? t(
            "Always on for a desync tunnel: the kernel accepts the connection and hands it to tunvless. QUIC is desynced too; a name it cannot open is refused, so the browser falls back to TCP. Names routed into it get no IPv6 addresses",
          )
        : t(
            "Faster for TCP: the kernel accepts the connection and hands it to tunvless without TUN. IPv4 only; UDP and IPv6 go as before",
          )}
    </div>
    {#if notes && tcpOff !== ""}
      <div class="hint bad">{offText}</div>
    {:else}
      {#if notes && tcpPort > 0}
        <div class="hint">
          {t("Now: tunvless listens on port {port}").replace("{port}", String(tcpPort))}
        </div>
      {/if}
      {#if notes && tcpSkipped.length > 0}
        <div class="hint">
          {t("Not used for: {names} (access list denies)").replace(
            "{names}",
            tcpSkipped.join(", "),
          )}
        </div>
      {/if}
    {/if}
  </div>
  {#if !tunnel.desync}
    <div class="controls">
      <Switch
        aria-label={t("TCP through the kernel")}
        checked={tunnel.advanced.kernelTcp}
        onCheckedChange={(v: boolean) => (tunnel.advanced.kernelTcp = v)}
      />
    </div>
  {/if}
</div>
{#if !tunnel.desync}
  <div class="row">
    <div class="label">
      <div class="name">{t("ClientHello fingerprint")}</div>
      <div class="hint">
        {t("Which browser's TLS ClientHello the connection imitates; empty takes it from the link")}
      </div>
      {#if tunnel.advanced.fingerprint === "firefox"}
        <div class="hint">
          {t(
            "Firefox lists AES first: a server with AES hardware picks it, which can slow connections without Vision on a router without AES",
          )}
        </div>
      {/if}
    </div>
    <div class="controls">
      <span class="field">
        <Select
          ariaLabel={t("ClientHello fingerprint")}
          options={fingerprintOptions}
          selected={tunnel.advanced.fingerprint}
          onValueChange={(v: string) =>
            (tunnel.advanced.fingerprint = v as typeof tunnel.advanced.fingerprint)}
        />
      </span>
    </div>
  </div>
  <div class="row">
    <div class="label">
      <div class="name">{t("Own CA")}</div>
      <div class="hint">
        {t("Path to a CA certificate file on the router; empty for the system ones")}
      </div>
    </div>
    <div class="controls">
      <input
        type="text"
        class="wide"
        aria-label={t("Own CA")}
        placeholder="/opt/etc/ssl/ca.pem"
        bind:value={tunnel.advanced.ca}
      />
    </div>
  </div>
{/if}
