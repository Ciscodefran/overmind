# Slice 6: overmind/tracer image. Replaces busybox:latest in the
# tracer flow. CMD runs print-marker.sh by default, but Job.cmd from
# the master still wins (slice 5's --assert-nfs path overrides cmd;
# OVERMIND_TEST_CMD overrides still work too).
FROM alpine:3
RUN apk add --no-cache bash coreutils
COPY print-marker.sh /usr/local/bin/tracer
RUN chmod +x /usr/local/bin/tracer
CMD ["tracer"]
