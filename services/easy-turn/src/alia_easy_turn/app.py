"""Bounded HTTP contract; model work stays off the HTTP event loop."""

import asyncio
import base64
import binascii
import logging
import math
import re
import threading
import time
from typing import Annotated, Literal, Protocol

from fastapi import FastAPI, Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse
from pydantic import BaseModel, ConfigDict, Field, StrictInt, StrictStr

SAMPLE_RATE = 16000
MIN_AUDIO_BYTES = 3200  # 100 ms, enough for the upstream STFT and subsampling.
MAX_AUDIO_BYTES = 30 * SAMPLE_RATE * 2
MAX_BASE64_CHARS = 4 * ((MAX_AUDIO_BYTES + 2) // 3)
MAX_BODY_BYTES = MAX_BASE64_CHARS + 4096
STATES = ("complete", "incomplete", "backchannel", "wait")
IDENTIFIER = r"^[A-Za-z0-9._:-]{1,128}$"
U64_MAX = (1 << 64) - 1
LOGGER = logging.getLogger("uvicorn.error")


class AudioWindow(BaseModel):
    model_config = ConfigDict(extra="forbid")
    encoding: Literal["pcm_s16le"]
    sample_rate_hz: Annotated[StrictInt, Field(ge=16000, le=16000)]
    channels: Annotated[StrictInt, Field(ge=1, le=1)]
    data_base64: StrictStr  # The pre-JSON body bound limits allocation.


class DetectRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    request_id: Annotated[StrictStr, Field(pattern=IDENTIFIER)]
    generation_epoch: Annotated[StrictInt, Field(ge=0, le=U64_MAX)]
    audio: AudioWindow


class Detector(Protocol):
    """The single real model implementation and explicitly injected test doubles."""

    metadata: dict

    def detect(self, pcm: bytes) -> tuple[str, str]: ...


def error(status: int, code: str, message: str, retryable: bool = False, **ids):
    return JSONResponse(
        status_code=status,
        content={**ids, "error": {"code": code, "message": message, "retryable": retryable}},
        headers={"Cache-Control": "no-store"},
    )


def correlation(body) -> dict:
    """Recover only bounded validated correlation fields, never echo audio/errors."""
    ids = {}
    if isinstance(body, dict):
        request_id = body.get("request_id")
        epoch = body.get("generation_epoch")
        if isinstance(request_id, str) and re.fullmatch(IDENTIFIER, request_id):
            ids["request_id"] = request_id
        if type(epoch) is int and 0 <= epoch <= U64_MAX:
            ids["generation_epoch"] = epoch
    return ids


class BodyLimit:
    """Reject oversized/chunked bodies before framework JSON parsing allocates them."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] != "http":
            return await self.app(scope, receive, send)
        body = bytearray()
        while True:
            message = await receive()
            if message["type"] == "http.disconnect":
                return
            chunk = message.get("body", b"")
            if len(body) + len(chunk) > MAX_BODY_BYTES:
                return await error(413, "audio_too_large", "Request body exceeds the audio window limit.")(
                    scope, receive, send
                )
            body.extend(chunk)
            if not message.get("more_body", False):
                break
        delivered = False

        async def replay():
            nonlocal delivered
            if not delivered:
                delivered = True
                return {"type": "http.request", "body": bytes(body), "more_body": False}
            return await receive()

        await self.app(scope, replay, send)


def create_app(detector: Detector, *, inference_timeout: float = 60.0) -> FastAPI:
    if not math.isfinite(inference_timeout) or inference_timeout <= 0:
        raise ValueError("inference_timeout must be positive")
    app = FastAPI(title="Alia Easy-Turn", version="1", docs_url=None, redoc_url=None)
    app.add_middleware(BodyLimit)
    # One resident model, one inference at a time. No unbounded request queue.
    slot = threading.Lock()
    active_since: float | None = None
    running: set[asyncio.Task] = set()

    @app.exception_handler(RequestValidationError)
    async def invalid_request(_request: Request, exc: RequestValidationError):
        return error(422, "invalid_request", "Request does not match the v1 audio contract.",
                     **correlation(exc.body))

    @app.get("/health")
    async def health():
        with slot:
            elapsed = 0 if active_since is None else time.perf_counter() - active_since
            status = "ready" if active_since is None else (
                "overdue" if elapsed >= inference_timeout else "busy"
            )
        return JSONResponse(
            status_code=503 if status == "overdue" else 200,
            content={"status": status, "model_loaded": True, "model": detector.metadata,
                     "inference_elapsed_ms": round(elapsed * 1000)},
            headers={"Cache-Control": "no-store"},
        )

    @app.get("/v1/capabilities")
    async def capabilities():
        return {
            "api_version": "1", "model": detector.metadata,
            "audio": {"encoding": "pcm_s16le", "sample_rate_hz": SAMPLE_RATE,
                      "channels": 1, "min_duration_ms": 100, "max_duration_ms": 30000},
            "states": STATES, "max_concurrent_requests": 1,
            "inference_timeout_ms": inference_timeout * 1000,
            "streaming": False, "cancellation": "caller_discards_stale_result",
        }

    def infer(pcm: bytes, request_id: str, generation_epoch: int, accepted_at: float):
        nonlocal active_since
        start = time.perf_counter()
        try:
            LOGGER.info(
                "Easy-Turn native_started request_id=%s generation_epoch=%d at_unix_ms=%d queue_ms=%.3f",
                request_id, generation_epoch, time.time_ns() // 1_000_000,
                (start - accepted_at) * 1000,
            )
            transcript, state = detector.detect(pcm)
            if not isinstance(transcript, str) or state not in STATES:
                raise ValueError("invalid model output")
            elapsed = (time.perf_counter() - start) * 1000
            LOGGER.info(
                "Easy-Turn native_finished request_id=%s generation_epoch=%d at_unix_ms=%d "
                "native_ms=%.3f status=success state=%s",
                request_id, generation_epoch, time.time_ns() // 1_000_000, elapsed, state,
            )
            return transcript, state, elapsed
        except Exception as exc:
            LOGGER.error(
                "Easy-Turn native_finished request_id=%s generation_epoch=%d at_unix_ms=%d "
                "native_ms=%.3f status=error error_type=%s",
                request_id, generation_epoch, time.time_ns() // 1_000_000,
                (time.perf_counter() - start) * 1000, type(exc).__name__,
            )
            raise
        finally:
            # A timed-out/cancelled HTTP caller cannot free a still-running model.
            with slot:
                active_since = None

    def completed(task):
        running.discard(task)
        if not task.cancelled():
            task.exception()  # Retrieve late failures without logging transcripts.

    @app.post("/v1/detect")
    async def detect(request: DetectRequest):
        ids = {"request_id": request.request_id, "generation_epoch": request.generation_epoch}
        try:
            pcm = base64.b64decode(request.audio.data_base64, validate=True)
        except (binascii.Error, ValueError):
            return error(422, "invalid_audio", "Audio must be valid base64 PCM s16le.", **ids)
        if len(pcm) > MAX_AUDIO_BYTES:
            return error(413, "audio_too_large", "Audio must not exceed 30 seconds.", **ids)
        if len(pcm) < MIN_AUDIO_BYTES or len(pcm) % 2:
            return error(422, "invalid_audio", "Audio must contain complete PCM16 samples and at least 100 ms.", **ids)
        nonlocal active_since
        with slot:
            if active_since is not None:
                return error(429, "busy", "The model is still processing an audio window.", True, **ids)
            accepted_at = active_since = time.perf_counter()
        LOGGER.info(
            "Easy-Turn accepted request_id=%s generation_epoch=%d at_unix_ms=%d pcm_bytes=%d audio_ms=%.3f",
            request.request_id, request.generation_epoch, time.time_ns() // 1_000_000,
            len(pcm), len(pcm) * 1000 / (SAMPLE_RATE * 2),
        )
        task = asyncio.create_task(asyncio.to_thread(
            infer, pcm, request.request_id, request.generation_epoch, accepted_at,
        ))
        running.add(task)
        task.add_done_callback(completed)
        try:
            transcript, state, elapsed = await asyncio.wait_for(asyncio.shield(task), inference_timeout)
        except asyncio.TimeoutError:
            LOGGER.warning(
                "Easy-Turn response_timeout request_id=%s generation_epoch=%d at_unix_ms=%d deadline_ms=%.3f",
                request.request_id, request.generation_epoch, time.time_ns() // 1_000_000,
                inference_timeout * 1000,
            )
            return error(504, "inference_timeout", "Inference exceeded its response deadline.", True, **ids)
        except Exception:
            return error(500, "inference_failed", "The model did not produce a valid turn result.", False, **ids)
        return JSONResponse(
            content={**ids, "transcript": transcript, "state": state,
                     "model": detector.metadata, "inference_ms": elapsed},
            headers={"Cache-Control": "no-store"},
        )

    return app
