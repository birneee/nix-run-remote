# Alpine Linux root filesystem with the ssh server and client: a host and a client without /nix/store
# for the VM test
{ pkgs, authorizedKey }:
let
  # release files stay available, packages in Alpine's repositories are replaced by newer builds
  releases = "https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/x86_64";
  minirootfs = pkgs.fetchurl {
    url = "${releases}/alpine-minirootfs-3.24.3-x86_64.tar.gz";
    hash = "sha256-+OHK+6mxsoO10w0G+YhcjSvBYf/pCDreji4VeBOlNAc=";
  };
  # the ISO carries the packages for the installer, OpenSSH among them
  iso = pkgs.fetchurl {
    url = "${releases}/alpine-virt-3.24.3-x86_64.iso";
    hash = "sha256-zcG8Dvxk2NYRvzcz9UhoFypUWIjf1yb1GL8nm8sP8a8=";
  };
  # with their dependencies that the minirootfs lacks
  packages = map (name: "apks/x86_64/${name}.apk") [
    "openssh-server-10.3_p1-r1"
    "openssh-server-common-10.3_p1-r1"
    "openssh-keygen-10.3_p1-r1"
    "openssh-client-default-10.3_p1-r1"
    "openssh-client-common-10.3_p1-r1"
    "libedit-20260508.3.1-r1"
    "libncursesw-6.6_p20260516-r0"
    "ncurses-terminfo-base-6.6_p20260516-r0"
  ];
in
pkgs.runCommand "alpine-rootfs" { nativeBuildInputs = [ pkgs.libarchive ]; } ''
  mkdir $out
  tar -xzf ${minirootfs} -C $out
  bsdtar -xf ${iso} ${toString packages}
  # an .apk is a gzipped tar stream with metadata files starting with a dot
  for package in ${toString packages}; do
    tar -xzf $package -C $out --ignore-zeros --warning=no-unknown-keyword --wildcards --exclude='.*'
  done

  echo 'alice:x:1000:1000::/home/alice:/bin/sh' >> $out/etc/passwd
  echo 'alice:x:1000:' >> $out/etc/group
  echo 'alice:*::0:::::' >> $out/etc/shadow
  install -D -m 644 ${pkgs.writeText "authorized_keys" authorizedKey} $out/home/alice/.ssh/authorized_keys
  echo 'Port 2222' > $out/etc/ssh/sshd_config.d/port.conf
''
