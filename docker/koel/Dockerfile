# Koel's locked packages also need bcmath, intl (php-standard-library) and xsl (veewee/xml).
FROM futago-legacy

RUN apt-get update \
    && apt-get install -y --no-install-recommends libicu-dev libxslt1-dev \
    && docker-php-ext-install -j"$(nproc)" bcmath intl xsl \
    && rm -rf /var/lib/apt/lists/*
