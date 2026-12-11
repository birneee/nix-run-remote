# VM test: nrr from a NixOS or Alpine client to NixOS and Alpine hosts over ssh;
# NixOS has a Nix daemon, trusting alice and not bob on the host; Alpine has no Nix
{
  pkgs,
  nix-run-remote,
  # "nixos" or "alpine"
  client,
}:
let
  inherit (import "${pkgs.path}/nixos/tests/ssh-keys.nix" pkgs) snakeOilPrivateKey snakeOilPublicKey;
  alpine = import ./alpine.nix {
    inherit pkgs;
    authorizedKey = snakeOilPublicKey;
  };
  # static C programs, installed setuid root in the Alpine host
  cProgram =
    name: source:
    pkgs.pkgsStatic.runCommandCC name { } ''
      mkdir -p $out/bin
      $CC -static -x c -o $out/bin/${name} - <<'EOF'
      ${source}
      EOF
    '';
  # prints the effective user id and NIX_REMOTE
  effectiveUser = cProgram "effective-user" ''
    #include <stdio.h>
    #include <stdlib.h>
    #include <unistd.h>
    int main(void) {
      const char *store = getenv("NIX_REMOTE");
      printf("%d %s\n", (int)geteuid(), store ? store : "-");
      return 0;
    }
  '';
  # like ephx: sets all its uids to root, so that its caller can't signal it, and waits for a child of
  # the caller's user, which writes "started" to the file in the argument, and "terminated" on SIGTERM
  stopProbe = cProgram "stop-probe" ''
    #define _GNU_SOURCE
    #include <fcntl.h>
    #include <signal.h>
    #include <sys/wait.h>
    #include <unistd.h>
    static int record;
    static void stopped(int signal) {
      if (signal == SIGHUP) write(record, "hung up\n", 8); else write(record, "terminated\n", 11);
      _exit(0);
    }
    int main(int argc, char **argv) {
      uid_t user = getuid();
      record = open(argv[1], O_WRONLY | O_CREAT | O_TRUNC, 0644);
      if (setresuid(0, 0, 0) != 0) return 1;
      pid_t child = fork();
      if (child == 0) {
        if (setresuid(user, user, user) != 0) return 1;
        signal(SIGTERM, stopped);
        signal(SIGHUP, stopped);
        write(record, "started\n", 8);
        for (;;) pause();
      }
      waitpid(child, NULL, 0);
      return 0;
    }
  '';
  # an Alpine root filesystem in `directory`; the Nix store drops write and sticky bits
  installAlpine = directory: ''
    rm -rf ${directory}
    cp -a ${alpine} ${directory}
    chmod -R u+w ${directory}
    chmod 1777 ${directory}/tmp
  '';
in
pkgs.testers.runNixOSTest {
  name = "nix-run-remote-${client}-client";
  globalTimeout = 1800;

  nodes = {
    client =
      { config, ... }:
      {
        environment.systemPackages = [ nix-run-remote ];
        # no network in the VM: the installables evaluate to these preloaded store paths
        virtualisation.additionalPaths = [
          pkgs.path
          pkgs.hello
          pkgs.bash
        ];
        virtualisation.memorySize = 3072;
        # evaluating nixpkgs reads its many files, which the host's store shared over 9p makes 25x slower
        virtualisation.useNixStoreImage = true;
        virtualisation.writableStore = true;
        # the Alpine client gets a copy of nixpkgs and its own store
        virtualisation.diskSize = 8192;
        nix.settings.substituters = pkgs.lib.mkForce [ ];
        programs.ssh.extraConfig = ''
          # fail instead of waiting for a password on the console
          BatchMode yes
          StrictHostKeyChecking no
          UserKnownHostsFile /dev/null
        '';

        # an Alpine client without Nix in /var/lib/alpine-client, run with systemd-nspawn per command
        systemd.services.alpine-client = pkgs.lib.mkIf (client == "alpine") {
          wantedBy = [ "multi-user.target" ];
          path = [ config.nix.package ];
          serviceConfig = {
            Type = "oneshot";
            RemainAfterExit = true;
          };
          script = ''
            ${installAlpine "/var/lib/alpine-client"}
            home=/var/lib/alpine-client/home/alice
            install -D -m 555 ${nix-run-remote}/bin/nrr /var/lib/alpine-client/usr/local/bin/nrr
            install -D -m 600 ${snakeOilPrivateKey} $home/.ssh/id_ecdsa
            printf 'BatchMode yes\nStrictHostKeyChecking no\nUserKnownHostsFile /dev/null\n' > $home/.ssh/config
            echo input > $home/input
            # a plain directory: nix reads `path:/nix/store/…` flakes from the file system, not the own store
            cp -r ${pkgs.path} $home/nixpkgs
            chmod -R u+w $home/nixpkgs
            # no network: the outputs to run, in the store nix uses without /nix
            nix --extra-experimental-features nix-command copy --no-check-sigs \
              --to "local?root=$home/.local/share/nix/root" \
              ${pkgs.hello} ${pkgs.bash}
            chown -R 1000:1000 $home
          '';
        };
      };

    host = {
      virtualisation.diskSize = 4096;
      virtualisation.memorySize = 1536;
      nix.settings = {
        substituters = pkgs.lib.mkForce [ ];
        trusted-users = [ "alice" ];
      };
      services.openssh.enable = true;
      security.sudo.extraRules = [
        {
          users = [ "bob" ];
          commands = [
            {
              command = "ALL";
              options = [ "NOPASSWD" ];
            }
          ];
        }
      ];
      users.users = {
        alice = {
          isNormalUser = true;
          openssh.authorizedKeys.keys = [ snakeOilPublicKey ];
        };
        bob = {
          isNormalUser = true;
          openssh.authorizedKeys.keys = [ snakeOilPublicKey ];
        };
      };

      # an Alpine host without Nix in a container, its sshd on port 2222 of the host network
      networking.firewall.allowedTCPPorts = [ 2222 ];
      systemd.services.alpine = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.openssh ];
        preStart = ''
          ${installAlpine "/var/lib/alpine"}
          chown -R 1000:1000 /var/lib/alpine/home/alice
          install -D -m 4755 -t /var/lib/alpine/usr/local/bin ${effectiveUser}/bin/effective-user ${stopProbe}/bin/stop-probe
          ssh-keygen -A -f /var/lib/alpine
        '';
        script = "exec systemd-nspawn --quiet --keep-unit --register=no -D /var/lib/alpine --as-pid2 /usr/sbin/sshd -D -e";
        serviceConfig = {
          Delegate = true;
          KillMode = "mixed";
        };
      };
    };
  };

  testScript = ''
    import shlex

    timeout = 600

    client_name = "${client}"
    clients = {
        "nixos": {"flake": "path:${pkgs.path}", "input": "/tmp/input"},
        "alpine": {"flake": "path:/home/alice/nixpkgs", "input": "/home/alice/input"},
    }
    # address, the user's home as seen from the host VM and by the user, whether the daemon is usable
    hosts = {
        "nixos-trusted": {"address": "alice@host", "home": "/home/alice", "user_home": "/home/alice", "daemon": True},
        "nixos": {"address": "bob@host", "home": "/home/bob", "user_home": "/home/bob", "daemon": False},
        "alpine": {
            "address": "alice@host:2222",
            "home": "/var/lib/alpine/home/alice",
            "user_home": "/home/alice",
            "daemon": False,
        },
    }

    # with a timeout, the driver runs commands in a background process group,
    # where reading stdin from the console stops nrr (SIGTTIN)
    def nrr(host, installable, args="", stdin="/dev/null"):
        command = f"nrr {hosts[host]['address']} {clients[client_name]['flake']}#{installable} {args} < {stdin}"
        if client_name == "alpine":
            # nspawn's --user cannot resolve users in Alpine; `su -l` resets PATH, which lacks /usr/local/bin
            # `--as-pid2`: as PID 1, nrr would not get signals without a handler
            command = (
                "systemd-nspawn --quiet --register=no --console=pipe --as-pid2 -D /var/lib/alpine-client --bind-ro=/etc/hosts "
                f"/bin/su -l alice -c {shlex.quote('/usr/local/bin/' + command)} < /dev/null"
            )
        return command

    # echoes a line of stdin and its argument, prints the mounts on /nix/store, exits with 3;
    # `cat` checks that host tools stay usable
    program = (
        'read -r line; echo "$line"; echo "$1"; '
        'while read -r mount; do if [[ $mount == *" /nix/store "* ]]; then echo "$mount"; fi; '
        "done < /proc/self/mountinfo; cat /dev/null; exit 3"
    )

    start_all()
    host.wait_for_open_port(22)
    host.wait_for_open_port(2222)
    client.wait_for_unit("multi-user.target")
    client.succeed("install -D -m 600 ${snakeOilPrivateKey} /root/.ssh/id_ecdsa")
    client.succeed("echo input > /tmp/input")

    with subtest("the Alpine host and client have no Nix"):
        client.succeed("ssh -p 2222 alice@host 'test ! -e /nix && grep -q Alpine /etc/os-release'")
        client.succeed("test ! -e /var/lib/alpine-client/nix")

    for host_name, host_info in hosts.items():
        root = f"{host_info['home']}/.local/share/nix/root"
        gc_root = f"{host_info['home']}/.local/share/nix-run-remote/nix"
        store = "/nix" if host_info["daemon"] else f"{root}/nix"
        name = f"{client_name} -> {host_name}"

        with subtest(f"{name}: runs a package"):
            assert client.succeed(nrr(host_name, "hello"), timeout=timeout) == "Hello, world!\n"
            host.succeed(f"ls {store}/store | grep -- -hello-")
            host.succeed(f"readlink {gc_root} | grep -- -nix-static-")
            host.succeed(f"test -x {root}$(readlink {gc_root})/bin/nix-store")

        with subtest(f"{name}: forwards arguments, stdin and the exit status, provides the store at /nix/store"):
            status, output = client.execute(
                nrr(host_name, "bash", f"-- -c {shlex.quote(program)} bash argument", clients[client_name]["input"]),
                timeout=timeout,
            )
            assert status == 3, f"exit status {status}"
            lines = output.splitlines()
            assert lines[:2] == ["input", "argument"], f"output {output!r}"
            visible = lines[-1]
            own_store = f"{host_info['user_home']}/.local/share/nix/root/nix/store"
            if host_info["daemon"]:
                # the daemon's store is the real one, nothing is mounted
                assert own_store not in visible, visible
            elif host_name == "nixos":
                # nix's chroot helper overlays the host's store first
                assert " overlay " in visible and f"lowerdir=/nix/store:{own_store}" in visible, visible
            else:
                # bind mounted in a chroot; the source is relative to the disk, which holds the container
                assert f"{own_store} /nix/store " in visible and " overlay " not in visible, visible

        with subtest(f"{name}: runs a command with several installables, one a store path, on PATH, and host tools"):
            command = shlex.quote("hello && command -v bash && uname -s")
            hello = "/nix/store/" + host.succeed(f"basename {store}/store/*-hello-[0-9]*").strip()
            output = client.succeed(nrr(host_name, "bash", f"{hello} -c sh -c {command}"), timeout=timeout)
            hello, bash, system = output.splitlines()
            assert hello == "Hello, world!" and "-bash-" in bash and system == "Linux", f"output {output!r}"

        with subtest(f"{name}: prepares without running, transfers nothing the second time"):
            link = f"{host_info['user_home']}/hello"
            output = client.succeed(f"{nrr(host_name, 'hello', f'--no-exec -o {link}')} 2>/tmp/stderr", timeout=timeout)
            assert output == "", f"output {output!r}"
            client.fail("grep 'copying path' /tmp/stderr")
            host.succeed(f"readlink {host_info['home']}/hello | grep -- -hello-")
            host.succeed(f"readlink {store}/var/nix/gcroots/auto/* | grep -x {link}")

        with subtest(f"{name}: hangs up the program when nrr is killed"):
            # SIGKILL: nrr can't react, ssh ends with it as with any other signal
            signals = f"{host_info['user_home']}/signals"
            hung_up = shlex.quote(f'trap "echo HUP > {signals}; exit 1" HUP; echo started > {signals}; sleep 60 & wait')
            client.succeed(f"({nrr(host_name, 'bash', f'-- -c {hung_up}')}) > /dev/null 2>&1 &")
            host.wait_until_succeeds(f"grep -x started {host_info['home']}/signals", timeout=timeout)
            client.succeed("pkill -KILL -x nrr")
            host.wait_until_succeeds(f"grep -x HUP {host_info['home']}/signals", timeout=30)

        with subtest(f"{name}: roots a prepared program until it runs"):
            prepared = f"{host_info['home']}/.local/share/nix-run-remote/prepared"
            client.succeed(f"{nrr(host_name, 'hello', '--no-exec')} 2>/tmp/stderr", timeout=timeout)
            client.fail("grep warning /tmp/stderr")
            host.succeed(f"readlink {prepared}/*-hello-*")
            client.succeed(nrr(host_name, "hello"), timeout=timeout)
            host.succeed(f"test -z \"$(ls -A {prepared})\"")

    # own stores are mounted in a user namespace, where setuid programs lose their rights
    with subtest(f"{client_name} -> nixos: --host-setuid runs sudo outside of the user namespace"):
        sudo_program = shlex.quote('sudo id -u && /run/wrappers/bin/sudo cat && sudo sh -c "exit 4"')
        status, output = client.execute(
            nrr("nixos", "bash", f"--host-setuid -- -c {sudo_program}", clients[client_name]["input"]),
            timeout=timeout,
        )
        assert (status, output) == (4, "0\ninput\n"), f"exit status {status}, output {output!r}"

    with subtest(f"{client_name} -> nixos: --sudo-store runs sudo's command as root in the store"):
        # the embedded nix is in bob's store only; the whole uid range shows there is no user namespace
        in_store = shlex.quote("sudo -nu root bash -c 'cat /proc/self/uid_map; ls /nix/store | grep -c nix-static'")
        output = client.succeed(
            nrr("nixos", "bash", f"--host-setuid --sudo-store -- -c {in_store}"), timeout=timeout
        )
        assert output.split() == ["0", "0", "4294967295", "1"], f"output {output!r}"
        # only root can mount the store
        status, output = client.execute(
            nrr("nixos", "bash", "--host-setuid --sudo-store -- -c 'sudo -nu nobody id -u'"), timeout=timeout
        )
        assert (status, output) == (126, ""), f"exit status {status}, output {output!r}"

    with subtest(f"{client_name} -> alpine: --host-setuid runs a setuid program outside of the user namespace"):
        effective_user = "-- -c /usr/local/bin/effective-user"
        assert client.succeed(nrr("alpine", "bash", effective_user), timeout=timeout) == "1000 -\n"
        # outside of the namespace, NIX_REMOTE names the own store
        own_store = "local?root=/home/alice/.local/share/nix/root"
        output = client.succeed(nrr("alpine", "bash", f"--host-setuid {effective_user}"), timeout=timeout)
        assert output == f"0 {own_store}\n", f"output {output!r}"
        from_command = "--host-setuid -c sh -c /usr/local/bin/effective-user"
        output = client.succeed(nrr("alpine", "hello", from_command), timeout=timeout)
        assert output == f"0 {own_store}\n", f"output {output!r}"

    def in_alpine(command):
        # as root in the container, whose sshd is the newest match
        return f"nsenter --all --target $(pgrep -n -f '/usr/sbin/[s]shd -D -e') /bin/sh -c {shlex.quote(command)}"

    # not in /tmp, which nspawn mounts for the container
    probe = "/home/alice/stop-probe"
    probe_in_host = f"/var/lib/alpine{probe}"
    probe_command = f"/usr/local/bin/stop-probe {probe}"

    def wait_until_probe_stopped(record="terminated"):
        host.wait_until_succeeds(f"grep -xE '{record}' {probe_in_host}", timeout=30)
        host.wait_until_fails("pgrep -f '/usr/local/bin/[s]top-probe'", timeout=30)

    with subtest(f"{client_name} -> alpine: a forwarded program is stopped with its forwarder"):
        # busybox's timeout execs the program, the forwarder, and signals only it
        for signal, expected_status in [("KILL", 137), ("TERM", 0)]:
            host.succeed(f"rm -f {probe_in_host}")
            in_timeout = shlex.quote(f"timeout -s {signal} 2 {probe_command}")
            status, output = client.execute(nrr("alpine", "bash", f"--host-setuid -- -c {in_timeout}"), timeout=timeout)
            # killed, the server stops the program; SIGTERM is relayed, and the program's status returned
            assert status == expected_status, f"SIG{signal}: exit status {status}, output {output!r}"
            wait_until_probe_stopped()

    def start_probe():
        host.succeed(f"rm -f {probe_in_host}")
        running = nrr("alpine", "bash", f"--host-setuid -- -c {shlex.quote(probe_command)}")
        client.succeed(f"({running}) > /dev/null 2>&1 &")
        host.wait_until_succeeds(f"grep -x started {probe_in_host}", timeout=timeout)

    def wait_until_server_stopped(record="terminated"):
        wait_until_probe_stopped(record)
        host.wait_until_fails(in_alpine("ls -d /tmp/nrr-host-setuid.*"), timeout=30)

    serve = "'[n]rr-host-setuid-[^ ]* serve '"

    with subtest(f"{client_name} -> alpine: a forwarded program is stopped with the server"):
        start_probe()
        host.succeed(f"pkill -TERM -f {serve}")
        wait_until_server_stopped()

    with subtest(f"{client_name} -> alpine: a forwarded program is stopped when the connection is lost"):
        start_probe()
        # the multiplexed client running the server; without a terminal, sshd sends no SIGHUP, `run` does
        client.succeed(f"pkill -KILL -f {serve}")
        # `run` hangs up all, the server among them, which may terminate the program first
        wait_until_server_stopped("hung up|terminated")

    with subtest(f"{client_name} -> alpine: the helper of --sudo-store mounts the store without /nix"):
        data = "/home/alice/.local/share"
        list_store = "/bin/sh -c '/bin/ls /nix/store | /bin/grep -c nix-static'"
        enter = f"{data}/nix-run-remote/*-nrr-host-setuid-* enter {data}/nix/root {list_store}"
        # twice, as the directory to chroot into is reused
        for _ in range(2):
            assert host.succeed(in_alpine(enter)) == "1\n"

    if client_name == "alpine":
        with subtest("the Alpine client used the embedded nix in its own store"):
            data = "/var/lib/alpine-client/home/alice/.local/share"
            client.succeed(f"readlink {data}/nix-run-remote/nix | grep -- -nix-static-")
            client.succeed(f"test -x {data}/nix/root$(readlink {data}/nix-run-remote/nix)/bin/nix")
  '';
}
