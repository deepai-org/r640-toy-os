# Static Linux workloads

Run `linux/cloud/fetch.sh /tmp/toy-payloads` with curl, sha256sum and UPX on
the build host. The script verifies the published x86-64 ELF payloads before
installing them. SQLite is distributed UPX-packed and unpacked before boot
so its startup needs no executable anonymous mappings.

For the SQLite transaction test, build from the repository root:

    docker buildx build --target test-image \
      --build-context linux-payload=/tmp/toy-payloads \
      --build-arg LINUX_EXECUTABLE=sqlite3 --build-arg LINUX_DIAGNOSTIC=1 \
      --build-arg TOY_IPV4=0xc0a801fd -o type=local,dest=out/sqlite .

On DV768M2, the published SQLite CLI created a table, inserted 6 and 7,
rolled back an insertion of 100, and selected the product of the minimum
and maximum. The toy OS diagnostic report showed stdout `42\n` and exit
status 0. SQLite also reported that the optional per-user startup file
could not be located. The database is in memory.

    python3 linux/python/status.py 192.168.1.253
