################################################################################
#
# wlan0-bootstrap
#
################################################################################

WLAN0_BOOTSTRAP_VERSION = 0.1.0
WLAN0_BOOTSTRAP_SITE = $(WLAN0_BOOTSTRAP_APP_DIR)
WLAN0_BOOTSTRAP_SITE_METHOD = local
WLAN0_BOOTSTRAP_DEPENDENCIES = hostapd wpa_supplicant dnsmasq iproute2 iw
WLAN0_BOOTSTRAP_LICENSE = MIT
WLAN0_BOOTSTRAP_LICENSE_FILES = LICENSE
WLAN0_BOOTSTRAP_VENDOR_DIR = $(DL_DIR)/wlan0-bootstrap-vendor

ifeq ($(BR2_PACKAGE_WLAN0_BOOTSTRAP_WIFI_RTL8723BS),y)
WLAN0_BOOTSTRAP_CARGO_FEATURE = wifi-rtl8723bs
endif
ifeq ($(BR2_PACKAGE_WLAN0_BOOTSTRAP_WIFI_AP6256),y)
WLAN0_BOOTSTRAP_CARGO_FEATURE = wifi-ap6256
endif

define WLAN0_BOOTSTRAP_PREPARE_VENDOR
	mkdir -p $(@D)/.cargo $(WLAN0_BOOTSTRAP_VENDOR_DIR)
	lock_hash=$$(sha256sum $(@D)/Cargo.lock | cut -d ' ' -f 1); \
	if [ ! -f $(WLAN0_BOOTSTRAP_VENDOR_DIR)/.cargo-lock.sha256 ] || \
		[ "$$lock_hash" != "$$(cat $(WLAN0_BOOTSTRAP_VENDOR_DIR)/.cargo-lock.sha256)" ]; then \
		rm -rf $(WLAN0_BOOTSTRAP_VENDOR_DIR).tmp; \
		cd $(@D) && \
		$(TARGET_MAKE_ENV) \
			$(PKG_CARGO_ENV) \
			cargo vendor --locked $(WLAN0_BOOTSTRAP_VENDOR_DIR).tmp >/dev/null; \
		rm -rf $(WLAN0_BOOTSTRAP_VENDOR_DIR); \
		mv $(WLAN0_BOOTSTRAP_VENDOR_DIR).tmp $(WLAN0_BOOTSTRAP_VENDOR_DIR); \
		printf '%s\n' "$$lock_hash" > $(WLAN0_BOOTSTRAP_VENDOR_DIR)/.cargo-lock.sha256; \
	fi
	printf '[source.crates-io]\nreplace-with = "vendored-sources"\n\n[source.vendored-sources]\ndirectory = "%s"\n' \
		$(WLAN0_BOOTSTRAP_VENDOR_DIR) > $(@D)/.cargo/config.toml
endef
WLAN0_BOOTSTRAP_PRE_BUILD_HOOKS += WLAN0_BOOTSTRAP_PREPARE_VENDOR

define WLAN0_BOOTSTRAP_BUILD_CMDS
	cd $(@D) && \
	$(TARGET_MAKE_ENV) \
		$(TARGET_CONFIGURE_OPTS) \
		$(PKG_CARGO_ENV) \
		cargo build \
			--offline \
			--features $(WLAN0_BOOTSTRAP_CARGO_FEATURE) \
			$(if $(BR2_ENABLE_DEBUG),,--release) \
			--manifest-path Cargo.toml \
			--locked
endef

define WLAN0_BOOTSTRAP_INSTALL_TARGET_CMDS
	cd $(@D) && \
	$(TARGET_MAKE_ENV) \
		$(TARGET_CONFIGURE_OPTS) \
		$(PKG_CARGO_ENV) \
		cargo install \
			--offline \
			--features $(WLAN0_BOOTSTRAP_CARGO_FEATURE) \
			--root $(TARGET_DIR)/usr/ \
			--bins \
			--path ./ \
			--force \
			--locked \
			-Z target-applies-to-host
endef

define WLAN0_BOOTSTRAP_INSTALL_INIT_SYSV
	rm -f $(TARGET_DIR)/etc/init.d/S99wlan0-bootstrap
	$(INSTALL) -D -m 0755 $(WLAN0_BOOTSTRAP_BUILDROOT_DIR)/S45wlan0-bootstrap \
		$(TARGET_DIR)/etc/init.d/S45wlan0-bootstrap
endef

define WLAN0_BOOTSTRAP_INSTALL_CONFIG
	$(INSTALL) -D -m 0600 $(@D)/configs.toml \
		$(TARGET_DIR)/etc/wlan0-bootstrap/config.toml
endef

define WLAN0_BOOTSTRAP_EXCLUDE_DHCPCD_WLAN0
	if [ -f $(TARGET_DIR)/etc/dhcpcd.conf ] && \
		! grep -Eq '^[[:space:]]*denyinterfaces[[:space:]].*(^|[[:space:]])wlan0([[:space:]]|$$)' \
			$(TARGET_DIR)/etc/dhcpcd.conf; then \
		printf '\n# wlan0-bootstrap owns wlan0; keep dhcpcd from adding a second lease.\ndenyinterfaces wlan0\n' \
			>> $(TARGET_DIR)/etc/dhcpcd.conf; \
	fi
endef

WLAN0_BOOTSTRAP_POST_INSTALL_TARGET_HOOKS += \
	WLAN0_BOOTSTRAP_INSTALL_CONFIG \
	WLAN0_BOOTSTRAP_EXCLUDE_DHCPCD_WLAN0
