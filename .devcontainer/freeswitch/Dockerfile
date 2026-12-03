FROM alpine:3.20

RUN apk add --no-cache freeswitch openssl \
    && mkdir -p /etc/freeswitch /etc/freeswitch/tls /var/log/freeswitch /var/run/freeswitch /var/lib/freeswitch/db \
    && openssl req -x509 -newkey rsa:2048 -nodes \
       -keyout /tmp/fs.key \
       -out /tmp/fs.crt \
       -days 3650 \
       -subj "/CN=freeswitch" \
       -addext "subjectAltName=DNS:freeswitch,DNS:localhost,IP:127.0.0.1,IP:172.21.0.4" \
    && cat /tmp/fs.crt /tmp/fs.key > /etc/freeswitch/tls/agent.pem \
    && cp /etc/freeswitch/tls/agent.pem /etc/freeswitch/tls/wss.pem \
    && cp /tmp/fs.crt /etc/freeswitch/tls/cafile.pem \
    && rm -f /tmp/fs.crt /tmp/fs.key \
    && chmod 600 /etc/freeswitch/tls/agent.pem /etc/freeswitch/tls/wss.pem

COPY freeswitch.xml /etc/freeswitch/freeswitch.xml

EXPOSE 5060/udp 5060/tcp 5061/tcp 16384-16404/udp

CMD ["freeswitch", "-nf", "-nonat"]
