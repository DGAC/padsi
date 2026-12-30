import asyncio


class SingleFlight:
    def __init__(self):
        self._inner: dict[object, asyncio.Future] = {}

    async def do(self, key:object, func, *args):
        fut = self._inner.get(key)
        if fut is None:
            loop = asyncio.get_running_loop()
            fut = asyncio.ensure_future(loop.run_in_executor(None, func, *args))
            self._inner[key] = fut
            # remove the entry once finished (success or failure)
            fut.add_done_callback(lambda _: self._inner.pop(key, None))
        return await asyncio.shield(fut)

    async def async_do(self, key:object, func, *args):
        fut = self._inner.get(key)
        if fut is None:
            fut = asyncio.ensure_future(func(*args))
            self._inner[key] = fut
            # remove the entry once finished (success or failure)
            fut.add_done_callback(lambda _: self._inner.pop(key, None))
        return await asyncio.shield(fut)
