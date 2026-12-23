from enum import StrEnum
from types import MappingProxyType


class ErrorCode(StrEnum):
    INVALID_SETTINGS = "invalid_settings"
    INVALID_TASK = "invalid_task"
    UNKNOWN_TASK = "unknown_task"
    INVALID_REQUEST = "invalid_request"
    INVALID_SCHEMA = "invalid_schema"
    VALIDATION_UNAVAILABLE = "validation_unavailable"
    MISSING_KEY = "missing_key"
    MALFORMED_KEY = "malformed_key"
    KEY_REJECTED = "key_rejected"
    MANAGEMENT_KEY = "management_key"
    STORE_UNAVAILABLE = "store_unavailable"
    CREDITS_REQUIRED = "credits_required"
    RATE_LIMITED = "rate_limited"
    FORBIDDEN = "forbidden"
    NETWORK_ERROR = "network_error"
    TIMEOUT = "timeout"
    PROVIDER_ERROR = "provider_error"
    PRIVACY_UNAVAILABLE = "privacy_unavailable"
    INVALID_RESPONSE = "invalid_response"
    INCOMPLETE_RESPONSE = "incomplete_response"
    CONTENT_FILTERED = "content_filtered"
    INVALID_STRUCTURED_OUTPUT = "invalid_structured_output"
    BATCH_NOT_FOUND = "batch_not_found"
    BATCH_NOT_READY = "batch_not_ready"
    BATCH_EXPIRED = "batch_expired"


_MESSAGES = MappingProxyType(
    {
        ErrorCode.INVALID_SETTINGS: "Use a supported provider and credential_source in settings.",
        ErrorCode.INVALID_TASK: (
            "Use a registered task with a unique nonblank name and a model policy "
            "this request supports."
        ),
        ErrorCode.UNKNOWN_TASK: "Choose a task registered with this Camlock client.",
        ErrorCode.INVALID_REQUEST: "Camlock received an invalid request.",
        ErrorCode.INVALID_SCHEMA: "Supply a valid object JSON Schema.",
        ErrorCode.VALIDATION_UNAVAILABLE: "Camlock could not run structured output validation.",
        ErrorCode.MISSING_KEY: (
            "Set the selected provider's API key variable or configure a dedicated app key."
        ),
        ErrorCode.MALFORMED_KEY: (
            "Replace the selected key with a regular provider API key without whitespace."
        ),
        ErrorCode.KEY_REJECTED: "The provider rejected the selected API key.",
        ErrorCode.MANAGEMENT_KEY: "Use a regular OpenRouter API key for this operation.",
        ErrorCode.STORE_UNAVAILABLE: "Camlock could not access the app credential store.",
        ErrorCode.CREDITS_REQUIRED: "The provider requires available credits for this request.",
        ErrorCode.RATE_LIMITED: "The provider rate limited the request.",
        ErrorCode.FORBIDDEN: "The provider denied permission for this request.",
        ErrorCode.NETWORK_ERROR: "Camlock could not reach the provider.",
        ErrorCode.TIMEOUT: "The provider request or structured output validation timed out.",
        ErrorCode.PROVIDER_ERROR: "The provider could not complete the request.",
        ErrorCode.PRIVACY_UNAVAILABLE: (
            "No provider endpoint for this model meets the required privacy settings."
        ),
        ErrorCode.INVALID_RESPONSE: "The provider returned an invalid response.",
        ErrorCode.INCOMPLETE_RESPONSE: "The provider returned an incomplete completion.",
        ErrorCode.CONTENT_FILTERED: "The provider filtered the response.",
        ErrorCode.INVALID_STRUCTURED_OUTPUT: "The completion did not match the JSON Schema.",
        ErrorCode.BATCH_NOT_FOUND: "The batch job was not found.",
        ErrorCode.BATCH_NOT_READY: "The batch job has not finished yet.",
        ErrorCode.BATCH_EXPIRED: "The batch results are no longer available.",
    }
)


class CamlockError(Exception):
    code: ErrorCode
    status_code: int | None
    retry_after: float | None

    def __init__(
        self,
        code: ErrorCode,
        *,
        status_code: int | None = None,
        retry_after: float | None = None,
    ) -> None:
        super().__init__(_MESSAGES[code])
        self.code = code
        self.status_code = status_code
        self.retry_after = retry_after

    def __reduce__(self) -> tuple[type["CamlockError"], tuple[ErrorCode], dict[str, object]]:
        return type(self), (self.code,), self.__dict__
