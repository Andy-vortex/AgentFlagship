"""Pair only with the isolated in-memory browser fixture, never an installed app."""
from pathlib import Path
from urllib.parse import urlsplit


def connect(page, folder):
    origin = urlsplit(page.url)
    assert origin.hostname == '127.0.0.1' and origin.scheme == 'http'
    token = (Path(folder) / 'fixture-session').read_text()
    page.get_by_label('本机开发会话凭据').fill(token)
    page.get_by_role('button', name='连接本地服务').click()
    page.get_by_label('本机开发会话凭据').wait_for(state='detached')

    def read(url):
        assert url.startswith('http://' + origin.netloc + '/api/')
        return page.request.get(url, headers={'Authorization': 'Bearer ' + token}, max_redirects=0)
    page.kernel_get = read
