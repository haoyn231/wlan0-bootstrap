document.addEventListener('DOMContentLoaded', () => {
  const wifiList = document.getElementById('wifi-list');
  const accessList = document.getElementById('access-list');
  const refreshBtn = document.getElementById('refresh-btn');
  const modal = document.getElementById('password-modal');
  const passwordInput = document.getElementById('password-input');
  const connectionStatus = document.getElementById('connection-status');
  const connectBtn = document.getElementById('connect-btn');
  let selectedSsid = '';

  async function update() {
    try {
      const [statusResponse, accessResponse] = await Promise.all([
        fetch('/api/status', { cache: 'no-store' }),
        fetch('/api/access', { cache: 'no-store' })
      ]);
      const status = await statusResponse.json();
      renderStatus(status);
      if (accessResponse.ok) renderAccess((await accessResponse.json()).access || []);
      if (!wifiList.dataset.loaded) renderNetworks(status.networks || []);
    } catch (_) {
      document.getElementById('state-pill').textContent = '管理页暂不可达';
    }
  }

  function renderStatus(status) {
    const pill = document.getElementById('state-pill');
    pill.textContent = stateLabel(status.state);
    pill.className = `pill ${status.last_error ? 'bad' : status.state === 'connected' ? 'good' : 'neutral'}`;
    document.getElementById('adapter-state').textContent = status.adapter.module;
    document.getElementById('adapter-detail').textContent = `${status.adapter.profile_match} · ${modeLabel(status.adapter.effective_mode)}`;
    document.getElementById('wifi-state').textContent = stateLabel(status.state);
    document.getElementById('wifi-detail').textContent = [status.ssid, status.address].filter(Boolean).join(' · ');
    document.getElementById('provisioning-state').textContent = status.provisioning.active ? '活动' : '未开启';
    const detail = [status.provisioning.interface, status.provisioning.scan_allowed ? '可实时扫描' : 'TDM 扫描不可用'];
    if (status.adapter.session_degraded) detail.push(`本次已降级：${status.adapter.degradation_reason || '并发不可用'}`);
    document.getElementById('provisioning-detail').textContent = detail.filter(Boolean).join(' · ');
    refreshBtn.disabled = !status.provisioning.active || !status.provisioning.scan_allowed;
    const error = document.getElementById('network-error');
    error.classList.toggle('hidden', !status.last_error);
    error.textContent = status.last_error ? `${status.last_error.code}: ${status.last_error.message}` : '';
    if (modal.classList.contains('open')) {
      if (status.state === 'connected') {
        connectionStatus.textContent = `已连接 ${status.ssid || selectedSsid}${status.address ? `，地址 ${status.address}` : ''}`;
        setTimeout(closeModal, 1200);
      } else if (status.last_error) {
        connectionStatus.textContent = `连接失败：${status.last_error.message}`;
        connectBtn.disabled = false;
      }
    }
  }

  async function scan() {
    refreshBtn.disabled = true;
    wifiList.innerHTML = '<div class="empty"><span class="spinner"></span>正在扫描…</div>';
    try {
      const response = await fetch('/api/scan', { method: 'POST' });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(body.message || `HTTP ${response.status}`);
      renderNetworks(body);
    } catch (error) {
      wifiList.innerHTML = `<div class="notice error">扫描失败：${escapeHtml(error.message)}</div>`;
    }
    await update();
  }

  function renderNetworks(networks) {
    wifiList.dataset.loaded = '1';
    if (!networks.length) {
      wifiList.innerHTML = '<div class="empty">扫描缓存为空。</div>';
      return;
    }
    wifiList.innerHTML = networks.map(network => `
      <button class="wifi-item" data-ssid="${escapeHtml(network.ssid)}" data-open="${network.security === 'OPEN'}">
        <img src="assets/wifi.svg" alt=""><span><strong>${escapeHtml(network.ssid)}</strong><small>${escapeHtml(network.security)}</small></span><b>${network.signal}%</b>
      </button>`).join('');
    wifiList.querySelectorAll('.wifi-item').forEach(item => item.addEventListener('click', () => {
      selectedSsid = item.dataset.ssid || '';
      item.dataset.open === 'true' ? connect(selectedSsid, '') : openModal(selectedSsid);
    }));
  }

  function renderAccess(entries) {
    accessList.innerHTML = entries.length ? entries.map(entry => `
      <article class="service-card"><div class="service-name">${escapeHtml(entry.channel)} · ${escapeHtml(entry.interface)}</div><a href="${escapeHtml(entry.url)}">${escapeHtml(entry.url)}</a></article>
    `).join('') : '<div class="empty">当前没有可达接口地址。</div>';
  }

  function openModal(ssid) {
    document.getElementById('modal-title').textContent = `连接 ${ssid}`;
    passwordInput.value = '';
    connectionStatus.textContent = '';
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
    const response = await fetch('/api/connect', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ ssid, password })
    });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) {
      connectionStatus.textContent = `提交失败：${body.message || response.status}`;
      connectBtn.disabled = false;
    } else {
      connectionStatus.textContent = '请求已接收，正在关联并获取地址…';
    }
  }

  function stateLabel(value) {
    return ({ starting: '正在启动', scanning: '正在扫描', connecting: '正在连接', connected: '已连接', provisioning: '等待配网', disconnected: '已断开', failed: '网络功能降级', shutting_down: '正在停止' })[value] || value;
  }
  function modeLabel(value) {
    return ({ down: '关闭', station: 'STA', provisioning_ap: '配网 AP', concurrent_ap_sta: 'AP+STA 并发' })[value] || value;
  }
  function escapeHtml(value) {
    return String(value).replace(/[&<>"']/g, char => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[char]);
  }

  refreshBtn.addEventListener('click', scan);
  document.getElementById('connect-form').addEventListener('submit', event => {
    event.preventDefault(); connect(selectedSsid, passwordInput.value || '');
  });
  document.getElementById('cancel-btn').addEventListener('click', closeModal);
  document.getElementById('modal-close').addEventListener('click', closeModal);
  update();
  setInterval(update, 2000);
});
