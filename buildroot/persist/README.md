# RK3576 persist.img source profile

The RK3576 SDK discovers this app-owned `persist` profile through its generic
board-level dispatcher:

```text
device/rockchip/.chips/rk3576/persist/prepare-staging.sh
```

The dispatcher overlays `app/*/buildroot/persist/default` trees into the root of
`persist.img`. Top-level `*.fs` files are consumed as fakeroot recipes and are
not included in the image.

Use this profile only for non-device-specific defaults, directory structure,
and schema markers. Do not commit serial numbers, calibration results, Wi-Fi
credentials, private keys, or generated tokens. Those values must be created or
provisioned on the device under `/persist`.

Current layout:

```text
wlan0-bootstrap/
├── .schema-version
└── config.toml
```

`config.toml` is generated during the SDK extra-parts build by
`persist/persist/prepare-staging.sh`, which installs the current
`app/wlan0-bootstrap/configs.toml` into the prepared partition tree. The build
fails if that source is missing, empty, or a symlink. Both files are mode
`0600`, and the directory is mode `0700`.

The full image includes `persist.img` and therefore restores this factory
profile. Development and OTA images intentionally omit `persist.img`, preserving
the existing partition. Defaults needed by already deployed devices are added
through the idempotent runtime migration helper rather than by overwriting the
partition during OTA.
