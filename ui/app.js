document.addEventListener('DOMContentLoaded', () => {
  const serviceList = document.getElementById('service-list');
  const accessUpdated = document.getElementById('access-updated');
  const backendPill = document.getElementById('backend-pill');
  const knownList = document.getElementById('known-list');
  const wifiList = document.getElementById('wifi-list');
  const refreshBtn = document.getElementById('refresh-btn');
  const modal = document.getElementById('password-modal');
  const modalTitle = document.getElementById('modal-title');
  const modalDescription = document.getElementById('modal-description');
  const passwordInput = document.getElementById('password-input');
  const connectForm = document.getElementById('connect-form');
  const connectionStatus = document.getElementById('connection-status');
  const connectBtn = document.getElementById('connect-btn');
  let selectedSsid = '';
  let selectedAttemptId = '';
  let latestOverview = null;

  document.querySelectorAll('.tab').forEach(tab => {
    tab.addEventListener('click', () => {
      document.querySelectorAll('.tab').forEach(item => item.classList.toggle('active', item === tab));
      document.querySelectorAll('.view').forEach(view => view.classList.toggle('active', view.id === `${tab.dataset.view}-view`));
    });
  });

  async function fetchJson(url, options = {}) {
    const response = await fetch(url, { cache: 'no-store', ...options });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(body.message || `HTTP ${response.status}`);
    return body;
  }

  async function updateOverview() {
    try {
      renderOverview(await fetchJson('/api/v2/overview'));
    } catch (_) {
      backendPill.className = 'pill bad';
      backendPill.textContent = '管理服务暂不可达';
    }
  }

  function renderOverview(overview) {
    latestOverview = overview;
    renderBackend(overview.network.observed.backend);
    renderAccess(overview.access);
    renderNetwork(overview.network);
    renderConnectProgress(overview.network.observed.connection_attempt, overview.network.observed.station);
  }

  function renderBackend(backend) {
    if (backend.available) {
      backendPill.className = 'pill good';
      backendPill.textContent = '网络后端可用';
    } else if (backend.initializing) {
      backendPill.className = 'pill neutral';
      backendPill.textContent = '正在初始化网络';
    } else {
      backendPill.className = 'pill bad';
      backendPill.textContent = '网络功能已降级';
    }
  }

  function renderAccess(access) {
    accessUpdated.textContent = access.updated_at ? `更新于 ${new Date(access.updated_at * 1000).toLocaleTimeString()}` : '';
    const services = Array.isArray(access.services) ? [...access.services] : [];
    services.sort((a, b) => Number(Boolean(b.primary)) - Number(Boolean(a.primary)));
    if (!services.length) {
      serviceList.innerHTML = '<div class="empty">尚未配置业务服务。管理页仍可正常使用。</div>';
      return;
    }
    serviceList.innerHTML = services.map(service => serviceHtml(service)).join('');
    bindCopyButtons();
  }

  function serviceHtml(service) {
    const preferred = service.preferred_url;
    const candidates = Array.isArray(service.candidates) ? service.candidates : [];
    return `
      <article class="service-card ${service.primary ? 'primary-service' : ''}">
        <div class="service-header">
          <div>
            <div class="service-name">${escapeHtml(service.name || service.id)}</div>
            <div class="health ${escapeAttr(service.health)}">${healthLabel(service.health)}</div>
          </div>
          ${service.primary ? '<span class="badge">主服务</span>' : ''}
        </div>
        <div class="preferred-row">
          ${preferred
            ? `<a href="${escapeAttr(preferred)}" class="preferred-link">${escapeHtml(preferred)}</a><button class="copy" data-copy="${escapeAttr(preferred)}">复制</button>`
            : '<span class="muted">没有可用主链接</span>'}
        </div>
        ${preferred && service.primary ? `<img class="qr" src="/api/v2/qr?url=${encodeURIComponent(preferred)}" alt="主链接二维码">` : ''}
        <details>
          <summary>查看 ${candidates.length} 个候选链路</summary>
          <div class="candidate-list">${candidates.map(candidateHtml).join('')}</div>
        </details>
      </article>`;
  }

  function candidateHtml(candidate) {
    const detail = [candidate.interface, candidate.latency_ms != null ? `${candidate.latency_ms} ms` : '', candidate.error || '']
      .filter(Boolean).join(' · ');
    return `<div class="candidate">
      <span class="candidate-kind">${linkLabel(candidate.kind)}</span>
      <div><a href="${escapeAttr(candidate.url)}">${escapeHtml(candidate.url)}</a><small>${escapeHtml(detail)}</small></div>
      <span class="dot ${escapeAttr(candidate.health)}" title="${escapeAttr(candidate.health)}"></span>
    </div>`;
  }

  function renderNetwork(network) {
    const observed = network.observed;
    const ap = observed.ap;
    const station = observed.station;
    const attempt = observed.connection_attempt;
    document.getElementById('ap-state').textContent = ap.running ? '运行中' : '未运行';
    document.getElementById('ap-detail').textContent = [ap.ssid, ap.address, ap.interface, ap.concurrent ? 'AP+STA 并发' : 'AP 优先模式'].filter(Boolean).join(' · ');
    document.getElementById('sta-state').textContent = stateLabel(station.state);
    document.getElementById('sta-detail').textContent = [station.ssid, station.address, `${observed.sta_leases.length} 个 lease`].filter(Boolean).join(' · ');
    document.getElementById('attempt-state').textContent = attempt ? attemptLabel(attempt.state) : '暂无尝试';
    document.getElementById('attempt-detail').textContent = attempt ? attemptDetail(attempt) : '没有已知网络时，这是正常状态。';
    const attemptError = document.getElementById('attempt-error');
    attemptError.classList.toggle('hidden', !(attempt && attempt.state === 'failed' && attempt.error));
    attemptError.textContent = attempt && attempt.error ? attempt.error.message : '';

    const globalError = observed.backend.error || observed.last_error;
    const errorBox = document.getElementById('network-error');
    errorBox.classList.toggle('hidden', !globalError);
    errorBox.textContent = globalError ? `${globalError.reason}: ${globalError.message}` : '';
  }

  function attemptDetail(attempt) {
    const parts = [attempt.ssid, sourceLabel(attempt.source)];
    if (attempt.next_retry_at) {
      parts.push(`下次重试 ${new Date(attempt.next_retry_at * 1000).toLocaleTimeString()}`);
    }
    return parts.filter(Boolean).join(' · ');
  }

  async function loadKnownNetworks() {
    try {
      const body = await fetchJson('/api/v2/network/known');
      renderKnownNetworks(body.networks || []);
    } catch (error) {
      knownList.innerHTML = `<div class="notice error">读取已知网络失败：${escapeHtml(error.message)}</div>`;
    }
  }

  function renderKnownNetworks(networks) {
    if (!Array.isArray(networks) || !networks.length) {
      knownList.innerHTML = '<div class="empty">尚未配置网络。STA 保持未配置状态，设备 AP 会继续运行。</div>';
      return;
    }
    const currentSsid = latestOverview?.network?.observed?.station?.state === 'connected'
      ? latestOverview.network.observed.station.ssid
      : '';
    knownList.innerHTML = networks.map(network => `
      <article class="network-item">
        <div class="network-row">
          <div class="network-main">
            <img src="assets/wifi.svg" alt="">
            <span>
              <strong>${escapeHtml(network.ssid)}</strong>
              <small>${escapeHtml(network.security || 'Unknown')} · 最近成功 ${formatTimestamp(network.last_connected_at)}</small>
            </span>
            ${currentSsid === network.ssid ? '<span class="status-chip">当前</span>' : ''}
            ${network.disabled ? '<span class="status-chip off">已禁用</span>' : ''}
          </div>
          <div class="network-actions">
            <button class="network-action primary" data-known-connect="${escapeAttr(network.ssid)}" ${network.disabled ? 'disabled' : ''}>连接</button>
            <button class="network-action" data-change-password="${escapeAttr(network.ssid)}">修改密码</button>
            <button class="network-action" data-toggle-ssid="${escapeAttr(network.ssid)}" data-enable="${network.disabled}">${network.disabled ? '启用' : '禁用'}</button>
            <button class="network-action danger" data-forget-ssid="${escapeAttr(network.ssid)}">忘记</button>
          </div>
        </div>
      </article>`).join('');
    bindKnownActions();
  }

  function bindKnownActions() {
    knownList.querySelectorAll('[data-known-connect]').forEach(button => button.addEventListener('click', () => connectKnown(button.dataset.knownConnect || '')));
    knownList.querySelectorAll('[data-change-password]').forEach(button => button.addEventListener('click', () => openModal(button.dataset.changePassword || '', true)));
    knownList.querySelectorAll('[data-toggle-ssid]').forEach(button => button.addEventListener('click', () => setKnownEnabled(button.dataset.toggleSsid || '', button.dataset.enable === 'true')));
    knownList.querySelectorAll('[data-forget-ssid]').forEach(button => button.addEventListener('click', () => forgetKnown(button.dataset.forgetSsid || '')));
  }

  async function connectKnown(ssid) {
    await runKnownAction('/api/v2/network/known/connect', { ssid }, body => {
      selectedSsid = ssid;
      selectedAttemptId = body.attempt_id || '';
    });
  }

  async function setKnownEnabled(ssid, enabled) {
    await runKnownAction('/api/v2/network/known/set-enabled', { ssid, enabled });
  }

  async function forgetKnown(ssid) {
    if (!window.confirm(`确认忘记“${ssid}”？设备将删除该网络的凭据。`)) return;
    await runKnownAction('/api/v2/network/known/forget', { ssid });
  }

  async function runKnownAction(url, payload, onSuccess = () => {}) {
    try {
      const body = await fetchJson(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
      onSuccess(body);
      await Promise.all([updateOverview(), loadKnownNetworks()]);
    } catch (error) {
      window.alert(`操作失败：${error.message}`);
    }
  }

  async function loadCachedNetworks() {
    try {
      renderWifi(await fetchJson('/api/v2/network/scan'));
    } catch (error) {
      wifiList.innerHTML = `<div class="notice error">读取扫描缓存失败：${escapeHtml(error.message)}</div>`;
    }
  }

  async function scanNetworks() {
    refreshBtn.disabled = true;
    wifiList.innerHTML = '<div class="empty"><span class="spinner"></span>正在扫描…</div>';
    try {
      renderWifi(await fetchJson('/api/v2/network/scan', { method: 'POST' }));
    } catch (error) {
      wifiList.innerHTML = `<div class="notice error">扫描失败：${escapeHtml(error.message)}</div>`;
    } finally {
      refreshBtn.disabled = false;
      await updateOverview();
    }
  }

  function renderWifi(networks) {
    if (!Array.isArray(networks) || !networks.length) {
      wifiList.innerHTML = '<div class="empty">没有发现 Wi‑Fi。设备 AP 不受影响。</div>';
      return;
    }
    wifiList.innerHTML = networks.map(network => `
      <article class="network-item">
        <div class="network-row">
          <div class="network-main">
            <img src="assets/wifi.svg" alt="">
            <span><strong>${escapeHtml(network.ssid)}</strong><small>${escapeHtml(network.security || 'Unknown')}</small></span>
          </div>
          <div class="network-actions">
            <span class="network-meta">${Number(network.signal || 0)}%</span>
            <button class="network-action primary" data-nearby-ssid="${escapeAttr(network.ssid)}" data-open="${network.security === 'Open'}">连接</button>
          </div>
        </div>
      </article>`).join('');
    wifiList.querySelectorAll('[data-nearby-ssid]').forEach(button => button.addEventListener('click', () => {
      const ssid = button.dataset.nearbySsid || '';
      if (button.dataset.open === 'true') connect(ssid, '');
      else openModal(ssid, false);
    }));
  }

  function openModal(ssid, changingPassword) {
    selectedSsid = ssid;
    selectedAttemptId = '';
    modalTitle.textContent = changingPassword ? `修改 ${ssid} 的密码` : `连接 ${ssid}`;
    modalDescription.textContent = changingPassword ? '原凭据会保留到新密码实际连接成功。' : '连接成功后才会保存此网络。';
    passwordInput.value = '';
    connectionStatus.textContent = '';
    connectBtn.disabled = false;
    modal.classList.add('open');
    modal.setAttribute('aria-hidden', 'false');
    setTimeout(() => passwordInput.focus(), 50);
  }

  function closeModal() {
    modal.classList.remove('open');
    modal.setAttribute('aria-hidden', 'true');
  }

  async function connect(ssid, password) {
    connectBtn.disabled = true;
    connectionStatus.textContent = '正在提交连接请求…';
    try {
      const body = await fetchJson('/api/v2/network/connect', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ssid, password })
      });
      selectedSsid = ssid;
      selectedAttemptId = body.attempt_id || '';
      connectionStatus.textContent = '请求已接收，设备 AP 将保持在线。';
      await updateOverview();
    } catch (error) {
      connectionStatus.textContent = `连接请求失败：${error.message}`;
      connectBtn.disabled = false;
    }
  }

  function renderConnectProgress(attempt, station) {
    if (!modal.classList.contains('open') || !attempt) return;
    if (selectedAttemptId && attempt.attempt_id !== selectedAttemptId) return;
    if (!selectedAttemptId && attempt.ssid !== selectedSsid) return;
    if (attempt.state === 'connected') {
      connectionStatus.textContent = `已连接 ${station.ssid || selectedSsid}${station.address ? `，地址 ${station.address}` : ''}`;
      connectBtn.disabled = false;
      loadKnownNetworks();
      setTimeout(closeModal, 1200);
    } else if (attempt.state === 'failed') {
      connectionStatus.textContent = `连接失败：${attempt.error?.message || '未知错误'}`;
      connectBtn.disabled = false;
    } else {
      connectionStatus.textContent = attempt.state === 'queued' ? '等待网络 actor 处理…' : '正在关联并获取地址…';
    }
  }

  function startEvents() {
    if (!window.EventSource) return;
    const source = new EventSource('/api/v2/events');
    source.onmessage = event => {
      try {
        const payload = JSON.parse(event.data);
        if (payload.snapshot) renderOverview(payload.snapshot);
      } catch (_) {
        // EventSource 会继续接收后续完整快照，单条坏事件无需中断连接。
      }
    };
    source.onerror = () => {
      backendPill.title = '实时事件连接中断，浏览器会自动重连；轮询仍在工作。';
    };
    source.onopen = () => { backendPill.title = '实时状态已连接'; };
  }

  function bindCopyButtons() {
    document.querySelectorAll('[data-copy]').forEach(button => button.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(button.dataset.copy || '');
        button.textContent = '已复制';
      } catch (_) {
        button.textContent = '复制失败';
      }
      setTimeout(() => { button.textContent = '复制'; }, 1000);
    }));
  }

  function healthLabel(value) {
    return ({ healthy: '健康', degraded: '需客户端验证', unhealthy: '不可用', unknown: '未知' })[value] || value;
  }
  function linkLabel(value) {
    return ({ business_ap: '设备 AP', provisioning_ap: '设备 AP', station: 'STA', ethernet: '有线', usb: 'USB', mdns: 'mDNS', adb: 'ADB' })[value] || value || '未知';
  }
  function stateLabel(value) {
    return ({ disabled: '已关闭', disconnected: '未连接', scanning: '扫描中', connecting: '连接中', connected: '已连接', error: '连接失败' })[value] || value || '未知';
  }
  function attemptLabel(value) {
    return ({ queued: '等待中', connecting: '连接中', connected: '已连接', failed: '失败' })[value] || value;
  }
  function sourceLabel(value) {
    return ({ startup: '启动自动连接', retry: '自动重试', reconnect: '掉线重连', manual: '手动提交', known_network: '已知网络操作' })[value] || value;
  }
  function formatTimestamp(value) {
    return value ? new Date(value * 1000).toLocaleString() : '从未';
  }
  function escapeHtml(value) {
    return String(value).replace(/[&<>"']/g, char => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[char]);
  }
  function escapeAttr(value) { return escapeHtml(value); }

  refreshBtn.addEventListener('click', scanNetworks);
  connectForm.addEventListener('submit', event => {
    event.preventDefault();
    connect(selectedSsid, passwordInput.value || '');
  });
  document.getElementById('cancel-btn').addEventListener('click', closeModal);
  document.getElementById('modal-close').addEventListener('click', closeModal);

  updateOverview();
  loadKnownNetworks();
  loadCachedNetworks();
  startEvents();
  setInterval(updateOverview, 30000);
  setInterval(loadKnownNetworks, 30000);
});
