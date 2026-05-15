#!/usr/bin/env bash
# Entrypoint for the slice 5 e2e NFS server container.
# Starts rpcbind + nfs-kernel-server + exports /srv/overmind to the
# compose network's worker, then tails until SIGTERM.
set -Eeuo pipefail

mkdir -p /srv/overmind
chown 1000:1000 /srv/overmind
chmod 0755 /srv/overmind

if [[ ! -f /srv/overmind/test-marker.txt ]]; then
  printf 'overmind-master-%s\n' "$(date +%s)" > /srv/overmind/test-marker.txt
fi
chown 1000:1000 /srv/overmind/test-marker.txt
chmod 0644 /srv/overmind/test-marker.txt

# Export to the compose network (the worker reaches us by name).
# fsid=0 is the NFSv4 root pseudo-fs convention.
echo '/srv/overmind 0.0.0.0/0(rw,sync,no_subtree_check,no_root_squash,fsid=0)' > /etc/exports

# rpcbind for v3 fallback; v4 doesn't strictly need it but starting it
# avoids noisy nfsd logs.
service rpcbind start
exportfs -ra
service nfs-kernel-server start

# Keep PID 1 alive.
exec tail -f /dev/null
