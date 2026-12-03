FROM alpine:3.20

RUN apk add --no-cache kamailio kamailio-db kamailio-sqlite kamailio-presence sqlite \
    && mkdir -p /etc/kamailio /var/run/kamailio \
    && cat /usr/share/kamailio/db_sqlite/standard-create.sql \
           /usr/share/kamailio/db_sqlite/presence-create.sql \
           /usr/share/kamailio/db_sqlite/dialog-create.sql \
       | sqlite3 /etc/kamailio/kamailio.sqlite \
    && chmod 666 /etc/kamailio/kamailio.sqlite

COPY kamailio.cfg /etc/kamailio/kamailio.cfg

EXPOSE 5060/udp 5060/tcp

CMD ["kamailio", "-DD", "-E", "-f", "/etc/kamailio/kamailio.cfg"]
