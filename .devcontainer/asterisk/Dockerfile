FROM alpine:3.20

COPY gen_tones.py /tmp/gen_tones.py

RUN apk add --no-cache asterisk asterisk-srtp asterisk-opus asterisk-sounds-en asterisk-sounds-moh openssl \
    && apk add --no-cache --virtual .tone-gen python3 \
    && python3 /tmp/gen_tones.py \
    && rm -f /tmp/gen_tones.py \
    && apk del .tone-gen \
    && chown -R asterisk:asterisk /var/lib/asterisk/sounds/en/tones \
    && mkdir -p /etc/asterisk/keys \
    && openssl req -x509 -newkey rsa:2048 -nodes \
       -keyout /etc/asterisk/keys/asterisk.key \
       -out /etc/asterisk/keys/asterisk.crt \
       -days 3650 \
       -subj "/CN=asterisk" \
       -addext "subjectAltName=DNS:asterisk,DNS:localhost,IP:127.0.0.1,IP:172.21.0.3" \
    && chown -R asterisk:asterisk /etc/asterisk/keys \
    && chmod 600 /etc/asterisk/keys/asterisk.key \
    && mkdir -p /var/spool/asterisk/voicemail \
    && chown -R asterisk:asterisk /var/spool/asterisk

COPY modules.conf pjsip.conf extensions.conf voicemail.conf musiconhold.conf rtp.conf logger.conf cli.conf /etc/asterisk/

EXPOSE 5060/udp 5060/tcp 5061/tcp 10000-10020/udp

CMD ["asterisk", "-f", "-vvv"]
